---
id: CTR.WIRE.PULL-ALL-DATA
version: 6
artifact: docs/schemas/command-data/pull-all.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_pull_all.rs::pull_all_reports_main_losses_only_in_preview
  - tests/cli_pull_all.rs::pull_all_force_replaces_every_set
  - tests/cli_pull_all.rs::an_extension_without_a_set_is_declared_and_pulled
  - tests/cli_pull_all.rs::a_pull_all_preview_reads_nothing_and_writes_nothing
---

# `data` команды `pull --all`

`pull --all` отвечает своей формой рядом с формой `pull <SET>` (`CTR.WIRE.PULL-DATA`):
команда в конверте та же, `pull`, а форму выбирает ключ `--all` вызова.

`sets` — выгрузка каждого набора формой `pull <SET>` в порядке обхода; после первого отказа
обход останавливается, и последняя запись — отказавший набор. Правила
[режима выгрузки](pull-data.md) применяются к каждому набору, включая повтор полного
экспорта по требованию `ibcmd`. При выполнении `--all --force` в DESIGNER
ни один набор не содержит `losses`. У превью в `sets` только
набор основной конфигурации. `declared` — наборы, которые команда дописала в
`v8project.yaml`, полями `name`, `type`, `path`, как их называет ответ `init`.
`declared: null` — состав базы не читали: у превью, которое платформу не запускает, и у
отказа до чтения; пустой список — читали, и ничего не объявлено: объявлять было нечего или
обход отказал раньше. `not_installed` — наборы расширений проекта, которых в базе нет: их не
выгружали. `if_installed` бывает только у превью — наборы расширений проекта, которые прогон
выгрузит, если их расширение в базе есть. `not_declared` — расширения без набора, которым
набор не объявлен, полями `name` и `reason`. Пустые `not_installed`, `not_declared` и
`if_installed` не пишутся.

**Что изменила версия 6.** У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)).

**Что изменила версия 5.** Каждая запись `sets` несёт форму `CTR.WIRE.PULL-DATA` версии 9:
у `mode_reason` новое значение `platform_rewrote_all` — выгрузка агента или Конфигуратора
переписала каждый файл набора.

**Что изменила версия 4.** Квитанция `provider` обхода и каждой записи `sets` несёт
необязательное `reason` формы `CTR.WIRE.PULL-DATA` версии 8. Квитанция обхода называет `whole`
только у `--force`; без него — `by_changes`, а каждый набор выбирает исполнителя по своему
объёму.

**Что изменила версия 3.** Каждая запись `sets` несёт форму `CTR.WIRE.PULL-DATA` версии 7:
`losses` — счёт и первые имена вместо перечня каждого пути.

**Что изменила версия 2.** Каждая запись `sets` несёт форму `CTR.WIRE.PULL-DATA` версии 6:
`requested_mode`, случившийся `mode` со значением `UNKNOWN` и необязательное `mode_reason`.

## Пример

```json
{
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "ok": true,
  "provider_dispatched": true,
  "declared": [{"name": "Sales", "type": "EXTENSION", "path": "src/ext/Sales"}],
  "not_installed": ["Old"],
  "sets": [
    {
      "provider": {"selected": "designer", "origin": {"kind": "default"}},
      "ok": true,
      "provider_dispatched": true,
      "up_to_date": false,
      "source_set": "main",
      "requested_mode": "INCREMENTAL",
      "mode": "INCREMENTAL",
      "target_path": "src/cf",
      "duration_ms": 2900,
      "message": "dump completed successfully"
    },
    {
      "provider": {"selected": "designer", "origin": {"kind": "default"}},
      "ok": true,
      "provider_dispatched": true,
      "up_to_date": false,
      "source_set": "Sales",
      "extension": "Sales",
      "requested_mode": "INCREMENTAL",
      "mode": "FULL",
      "mode_reason": "version_file",
      "target_path": "src/ext/Sales",
      "duration_ms": 3100,
      "message": "dump completed successfully"
    }
  ],
  "duration_ms": 8900
}
```
