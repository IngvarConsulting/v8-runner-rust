---
id: CTR.WIRE.INFOBASE-CREATE-DATA
version: 8
artifact: docs/schemas/command-data/infobase-create.schema.json
check:
  - tests/cli_infobase_cross_platform.rs::cold_yaxunit_creation_will_not_publish_over_a_late_target
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - tests/cli_init.rs::init_dry_run_plans_the_infobase_without_creating_it
  - tests/cli_infobase_recreate.rs::creating_from_dt_reports_only_an_exact_current_designer_license_failure
  - tests/cli_infobase_recreate.rs::a_dt_restore_with_safe_raw_options_uses_only_its_own_license_log_and_masks_credentials
  - tests/cli_infobase_copy.rs::debugging_on_a_copy_of_the_base_leaves_the_neighbour_untouched
  - tests/cli_infobase_copy.rs::a_preview_names_the_snapshot_and_a_wrong_source_is_refused
  - tests/cli_infobase_recreate.rs::a_recreated_file_base_is_new_and_keeps_a_foreign_file
---

# `data` команды `infobase create`

Команда доводит окружение до состояния, в котором можно собирать: создаёт базу и, для
формата EDT, рабочее пространство. Форма перечисляет шаги со статусом каждого, поэтому
пропущенный шаг виден так же явно, как сделанный, и не притворяется успехом.

В явных файловых режимах `--empty` и `--input` ответ содержит шаг создания ИБ.
Путь входного файла виден в сообщении запланированного или выполненного шага.

Под превью шаг, который был бы выполнен, отвечает `status: planned`, а `provider_dispatched` —
`false`: план построен, платформа найдена, но ничего не создано. Что значит признак, говорит
[общее правило](provider-dispatched-says-whether-an-executor-got-work.md).

**Что изменила версия 8.** `infobase create --source-set <SET>` добавляет
`data.preparation` с `source_set` и `publication` (`planned`, `not_published`,
`published`, `unconfirmed`). Шаги `create_stage`, `prepare_source_set` по
порядку зависимостей, `publish` и `record_generation` сообщают, до чего дошла
команда. Коллизия отвечает `target_exists` и `not_published`. Ранняя коллизия
и превью отвечают `provider_dispatched: false`; при поздней коллизии выполненная
подготовка отвечает `true`. Успешный вызов подтверждает публикацию и память о
применённых поколениях. Отказ после подтверждённого переноса отвечает
`ok: false` и `published`, а неопределённый перенос — `ok: false` и
`unconfirmed` с путями сохранённых материалов. Обычная команда без выбора
набора сохраняет прежнюю форму.

Повторяемый `--trust-extension <NAME>` добавляет шаг `configure_extension` для каждого
выбранного расширения. `data.preparation.trusted_extensions` содержит имена этих
наборов только после подтверждённой публикации; пустой список опускается.

**Что изменила версия 7.** При создании новой файловой ИБ командой `infobase create --input <файл.dt>`
код отказа остаётся `platform_failure`. Необязательное `data.platform_cause: "platform_license_unavailable"`
появляется при коде 1 у Конфигуратора и точной записи об отсутствии лицензии в свежем
`/Out` именно этого `/RestoreIB`. Код выхода раннера и квитанция запуска сохраняются.
Windows-вариант с промежуточным каталогом допускает проверенные аргументы, которые
не могут подменить операцию или её `/Out`. При неподтверждённом источнике, отсутствующем,
неполном или неоднозначном журнале поля нет. Текст и реквизиты в это поле не попадают. [Граница распознавания](../platform/prose-debt-only-shrinks.md).

На Windows при `infobase create --input <файл.dt>` шаг создания подтверждает успех после
публикации восстановленной базы. Значение `provider_dispatched: true` при отказе означает,
что Конфигуратор получил работу в промежуточном каталоге. Отказ до публикации сохраняет
итоговую цель и оставляет `data.platform_cause` доступным при подтверждённой ошибке лицензии.
Если публикация или уборка оставила файлы, ответ различает остаток промежуточного каталога и
неподтверждённое состояние цели. Отмена до публикации отвечает `cancelled`, когда её конец
подтверждён. При отмене во время публикации ответ показывает фактический исход после завершения
или отката. Если перенос подтверждён, а связь итогового файла с выбранной целью не
доказана, успешный шаг публикации сопровождается предупреждением о сохранённых метке
владельца и памяти. Если перенос подтверждён, но применить права итоговой папки не удалось, шаг отказывает,
называет установленную ИБ и сообщает, что метка владельца и память остались прежними.
Если сам исход переноса не установлен, шаг отказывает и называет
целевой каталог и сохранённую стадию. [Правило создания](../cli/infobase-create-follows-the-target-kind.md).

У `infobase create --from` форма называет источник копии — поле `source`: имя базы-источника
в местном слое (`infobase`) и абсолютный путь образа DT под `workPath` (`snapshot`); под
превью — путь, куда образ лёг бы. Без `--from` и пока база-источник не найдена, поля нет.

У `infobase create --recreate` первым идёт шаг `infobase recreate`, а поле `removed` называет
каждую часть прежней базы: `kind` — `file` (запись `1Cv8*` каталога файловой базы),
`database` (своя БД), `registration` (регистрация в кластере раннера) или `live_agent`
(простаивающий живой агент); `name` — путь, БД с сервером, база в кластере или pid агента;
`state` — `planned` (превью), `removed`, `restored` (возвращено после неудачи) или `left`
(осталось не на месте, шаг говорит где). Пустой список — удалять было нечего; без
`--recreate` поля нет.

**Что изменила версия 6.** У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)). Появилось необязательное поле `removed` — части прежней базы у `infobase create --recreate`; ответ без ключа прежний.

**Что изменила версия 5.** Общая квитанция `provider` получила необязательное поле `reason` (`whole` или `by_changes`) — почему цепочка умолчаний стоит в этом порядке. У этой команды поле допускается схемой, но не пишется: объём упорядочивает цепочку только у `push` и `pull` файловой базы ([правило](../use-cases/the-agent-leads-a-default-chain.md)).

**Что изменила версия 4.** Появилось необязательное поле `source` — источник копии у
`infobase create --from` (решение владельца от 05.10.2026, #330). Ответ без `--from` прежний.

**Что изменила версия 3.** Схема квитанции `provider` допускает необязательное поле
`endpoint` — точку входа сессии агента ([правило](a-session-receipt-names-its-endpoint.md)): тип квитанции
общий у всех команд. `infobase create` через сессию агента не идёт, и в её ответе поля нет;
значения на проводе прежние.

## Пример

```json
{
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "ok": true,
  "provider_dispatched": false,
  "duration_ms": 0,
  "steps": [
    {
      "target": "infobase",
      "action": "create",
      "status": "planned",
      "message": "would snapshot the infobase 'upstream' (file infobase '/work/erp/build/ib') to '/work/erp-wt/work/copies/upstream.dt' via /opt/1cv8/bin/1cv8 /DumpIB — the source must be free, the runner ends no sessions — and create file infobase '/work/erp-wt/build/ib' from it via /opt/1cv8/bin/1cv8 /RestoreIB",
      "duration_ms": 0
    },
    {
      "target": "edt_workspace",
      "action": "import",
      "status": "skipped",
      "message": "EDT workspace initialization is not applicable for format=DESIGNER",
      "duration_ms": 0
    }
  ],
  "source": {
    "infobase": "upstream",
    "snapshot": "/work/erp-wt/work/copies/upstream.dt"
  }
}
```
