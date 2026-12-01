---
id: CTR.WIRE.CONVERT-DATA
version: 5
artifact: docs/schemas/command-data/convert.schema.json
check:
  - tests/cli_convert.rs::live_external_receipts_match_the_inputs_and_record_the_empty_base_type_loss
  - tests/cli_convert.rs::convert_external_preview_and_live_receipts_describe_dispatched_bytes
  - src/support/source_descriptor.rs::external_identity_uses_only_direct_properties_of_the_object
  - src/use_cases/convert_sources/external_dump.rs::external_dump_keeps_inline_attributes_and_tabular_sections
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
---

# `data` команды `convert`

Перевод между XML платформы, проектом EDT и пакетом отчитывается направлением, охватом и
списком того, что получилось на выходе. Направление в ответе обязательно: команда выбирает
его из `--to`, формата проекта и вида входа (`INV.CLI.CONVERT-DIRECTION-IS-SET-BY-TO`), и
вызывающий узнаёт выбор отсюда, а не из своих предположений.

У направления с пакетом ответ несёт квитанцию `provider` — кто исполнял и кого пропустили
(`INV.CLI.A-PACKAGE-DIRECTION-OF-CONVERT-HAS-AN-EXECUTOR-CHAIN`). Охват `PACKAGE` значит,
что на входе был файл пакета: у записи `outputs[]` тогда нет `source_set`. `workspace_path`
— рабочая область EDT, и его нет у направления, которое обходится без `1cedtcli`.
Если экспорт из-за устаревшей регистрации обращался к отдельной области, поле называет
область последней попытки экспорта.

**Что изменила версия 5.** В направлении `EXTERNAL_TO_DESIGNER` охват равен `EXTERNAL`, исполнитель — `designer`. В `outputs[0]` пути `source_path` и `target_path` абсолютные. Поле `input_sha256` содержит SHA-256 входа в нижнем регистре. В живом прогоне это дайджест копии, переданной Конфигуратору. После проверки в `dump` записываются `object_type` (`ExternalDataProcessor` или `ExternalReport`), `object_name` из XML, относительный путь `descriptor` и лексикографически упорядоченный по `path` список `files`. В каждой записи есть путь с разделителем `/`, размер в байтах `size` и `sha256`. У превью поле `dump` отсутствует. По решению владельца для #835 выгрузка выполняется на пустой ИБ. Каждая квитанция внешнего файла содержит предупреждение `external_reference_types_may_change`. Оно указывает на возможность замены прикладного ссылочного типа строкой; установить факт замены из одной выгрузки нельзя.

**Что изменила версия 4.** У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)).

**Что изменила версия 3.** Общая квитанция `provider` получила необязательное поле `reason` (`whole` или `by_changes`) — почему цепочка умолчаний стоит в этом порядке. У этой команды поле допускается схемой, но не пишется: объём упорядочивает цепочку только у `push` и `pull` файловой базы ([правило](../use-cases/the-agent-leads-a-default-chain.md)).

## Пример

```json
{
  "ok": true,
  "provider_dispatched": true,
  "direction": "DESIGNER_TO_PACKAGE",
  "scope": "SINGLE",
  "source_set": "Sales",
  "outputs": [
    {
      "source_set": "Sales",
      "source_path": "src/sales",
      "target_path": "build/convert/out/packages/Sales.cfe"
    }
  ],
  "provider": {
    "selected": "ibcmd",
    "origin": { "kind": "default" }
  },
  "duration_ms": 10420
}
```
