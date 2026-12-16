---
id: CTR.WIRE.PULL-DATA
version: 10
artifact: docs/schemas/command-data/pull.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - tests/mcp_stdio.rs::mcp_stdio_tools_answer_in_the_forms_of_their_commands
  - tests/cli_dump.rs::a_pull_answer_does_not_grow_with_the_losses
  - tests/cli_dump.rs::dump_ibcmd_incremental_json_success
  - tests/mcp_stdio.rs::mcp_stdio_dump_config_by_changes_skips_the_ibcmd_forecast
  - tests/contract_receipt.rs::a_file_base_picks_the_executor_by_the_size_of_the_operation
---

# `data` команды `pull`

Выгрузка базы обратно в файлы проекта отчитывается тем, куда легли файлы и каким режимом:
полным, инкрементальным или частичным. У частичного форма дополнительно называет
селекторы — и запрошенный, и приведённый к каноническому виду, потому что раннер их
нормализует и вызывающий обязан видеть результат нормализации.

Инструмент MCP `dump_config` отвечает этой же формой.

При обычной выгрузке `ibcmd` по описи успех `export --base` даёт `INCREMENTAL` без
`mode_reason`. Если платформа потребовала полный экспорт, его успех даёт `FULL` с
`platform_forecast`. Значение сохраняется и при полном прогнозе выборки объектов.
Только у выборки `ibcmd` остаётся `UNKNOWN` из-за недоступного или незнакомого прогноза.
[Определение режима](../use-cases/the-dump-mode-is-forecast-in-the-same-command.md).

Размер ответа не растёт с числом файлов в каталоге набора: потери он называет счётом и
первыми именами, а не каждым путём.

**Что изменила версия 10.** У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)).

**Что изменила версия 9.** У `mode_reason` новое значение `platform_rewrote_all`: выгрузка
агента или Конфигуратора с обновлением переписала каждый файл набора, и случившийся режим —
`FULL` ([правило](../use-cases/the-dump-mode-is-forecast-in-the-same-command.md)). Агент и
Конфигуратор прогноза больше не спрашивают: `platform_forecast` у них не бывает, а `UNKNOWN` с
`unknown` означает, что не удался перечень каталога после выгрузки. У `ibcmd` всё прежнее.
Прежде полную выгрузку агента и Конфигуратора называл прогноз `FullDump`, а выгрузку,
переписавшую всё при смене версий всех объектов, ответ называл `INCREMENTAL`.

**Что изменила версия 8.** Квитанция `provider` получила необязательное поле `reason` — почему
цепочка умолчаний стоит в этом порядке: `whole` — каждый набор команды идёт целиком, и первым
стоит `ibcmd`; `by_changes` — хоть один набор идёт по изменившемуся или выборкой, и первым
стоит агент ([правило](../use-cases/the-agent-leads-a-default-chain.md)). Поле есть только у
умолчания файловой базы, которое раннер упорядочил по объёму; у ключа `providers.*`, у кластера,
автономного сервера и подключённого агента его нет. Прежде объём выбор не менял.

**Что изменила версия 7.** `losses` — объект, а не перечень: `count` — сколько путей
пропадает, `named` — первые из них, не больше двадцати. Пути прежние: от корня рабочей копии,
где гит ответил, полные, где нет. Прежде поле перечисляло каждый путь, и на каталоге в десятки
тысяч файлов вне учёта ответ рос до мегабайтов одной строкой.

**Что изменила версия 6.** Ответ называет и запрошенный режим (`requested_mode`), и
случившийся (`mode`): по плану раннера и по прогнозу платформы
([правило](../use-cases/the-dump-mode-is-forecast-in-the-same-command.md)). У `mode` новое
значение `UNKNOWN` — прогноз не распознан или не получен. Необязательное `mode_reason` говорит,
почему случившийся режим не тот, что просили: `version_file` — годной копии описи версий у
раннера нет (с #646 — копии в памяти раннера, а не файла в каталоге набора) или она не
распознана, `foreign_format` — версия формата не та, что пишет платформа, `platform_forecast` —
платформа предсказала полную выгрузку, `unknown` — режим не известен. Когда режим тот, что
просили, поля нет. Выборка `ibcmd` теперь называет случившимся режимом `INCREMENTAL` без
`mode_reason`: объекты она выбирать не умеет и выгружает изменившееся, о чём говорит
предупреждение в `message`. Прежде `mode` называл режим плана, а запрошенного
ответ не называл.

**Что изменила версия 5.** Появилось необязательное поле `losses` — перечень того, что в
каталоге набора пропадает безвозвратно, каждым путём: после выгрузки с согласием
(`--force`) — уничтоженное, у превью — что выгрузка уничтожила бы или на чём остановилась бы
без согласия. Пути гит называет от корня рабочей копии; где он не ответил, путь полный и
потерей считается каждый файл каталога. Когда терять нечего, поля нет
([правило](../use-cases/force-names-what-it-destroyed.md)). Прежде ответ уничтоженного не
называл.

## Пример

```json
{
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "ok": true,
  "provider_dispatched": false,
  "source_set": "main",
  "requested_mode": "FULL",
  "mode": "FULL",
  "target_path": "src/cf",
  "duration_ms": 0,
  "message": "would dump Full into 'src/cf' via /opt/1cv8/bin/1cv8; nothing written; it would discard in 'src/cf': 1 file(s) there exist nowhere else (src/cf/hand-written.xml)",
  "losses": {"count": 1, "named": ["src/cf/hand-written.xml"]}
}
```
