---
id: CTR.WIRE.CHECK-DATA
version: 10
artifact: docs/schemas/command-data/check.schema.json
check:
  - src/use_cases/check_syntax.rs::check_groups_module_messages_by_location_and_counts_each_context
  - src/use_cases/check_syntax.rs::check_keeps_ambiguous_findings_and_groups_before_masking
  - src/use_cases/check_syntax.rs::edt_groups_only_complete_locations_with_the_same_rule_and_severity
  - src/use_cases/check_syntax/bsp.rs::bsp_preserves_fields_and_does_not_invent_locations
  - src/use_cases/check_syntax/bsp.rs::empty_bsp_check_has_no_sarif_results
  - src/use_cases/check_syntax/bsp.rs::malformed_bsp_reports_are_never_clean
  - tests/cli_infobase_cross_platform.rs::bsp_requires_a_prepared_base_and_never_replaces_sarif
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - tests/cli_syntax.rs::a_preview_that_cannot_find_the_platform_still_reports_no_dispatch
---
# `data` команды `check`

Проверка синтаксиса отвечает разобранными замечаниями, а не текстом журнала. У каждого
замечания есть `kind`, и он определяет остальные поля: у модульного — путь, строка и
колонка, у объектного — имя объекта, у EDT — ещё и код проверки. Сводка отделена от
списка, чтобы вызывающий мог решить по числам, не разбирая замечания.

В версии 10 команда `check bsp` проверяет внедрение БСП только в готовой файловой
базе без изменения конфигурации. Серверный адрес и дополнительные ключи запуска
отклоняются до запуска платформы. Каждой записи отчёта соответствует одно объектное
замечание с полями `check` и `subsystem`. При `clean` и `issues_found` поле `bsp`
содержит пути `xml` и `sarif`, при выборе объявленного набора также `source_set`.
Существующий файл SARIF сохраняется без изменений. При отсутствии подтверждения
выполнения или повреждении XML статус равен `tool_failed`. Превью БСП не поддерживается.

Состав полей замечания закрыт у каждого вида: тело варианта лежит в той же ветке, что
и его `kind`, поэтому поле, не названное здесь, форму валит. До версии 3 состав полей
внутри вида оставался открытым, и добавленное поле проходило молча.

`status` отделяет чистую проверку от найденных замечаний и от упавшего инструмента:
третье — не результат проверки, и путать его с первыми двумя нельзя. Сюда же относится
случай, когда журнал инструмента ожидался и не прочитался: вердикта нет, и чистотой он не
становится. Поле `exit_code` при этом остаётся кодом выхода платформы, поэтому пара
`"status": "tool_failed"` при `"exit_code": 0` читается прямо — инструмент завершился
нулём, а его вердикт прочитать не удалось.

Четвёртое значение `status` — `planned`: так отвечает превью. Остальные три — приговоры
конфигурации, а превью конфигурацию не смотрело, поэтому `clean` из него был бы
приговором выдуманным. `exit_code` при `planned` равен `-1`: кода выхода не наблюдалось,
потому что платформа не запускалась. Поле остаётся обязательным и числовым — вызывающий,
читавший его раньше, читает его и теперь. `platform_log_path` превью не называет: каталог
журналов платформы не создаётся, и файла не будет.

Превью отвечает `provider_dispatched: false`, а план превью называет `status: planned`; что
значит признак, говорит [общее правило](provider-dispatched-says-whether-an-executor-got-work.md).
Ветка EDT квитанции `provider` не несёт ни в превью, ни в боевом прогоне — выбирать там не
из чего, EDT CLI ищется напрямую.

Необязательное поле `message` называет предмет словами: превью говорит им, что было бы
выполнено — команду платформы с режимами и найденную утилиту.

Поле `check_name` называет, чем платформа выполнила проверку, и набор его значений
закрыт: `designer-config`, `edt` или `bsp`. Прежнее `designer-modules` исчезло вместе с отдельным
путём `/CheckModules` — режимы проверки модулей выполняет `/CheckConfig`, и вызов прежнего
имени отвечает под новым. Это же значение попадает в имя файла журнала платформы, поэтому у проверки модулей он
теперь `syntax_designer-config_*.log`; у ветки EDT в имя входит ещё и набор исходников —
`syntax_edt_<набор>_*.log`.

**Что изменила версия 9.** В пределах одной проверки набора одинаковые замечания
модуля идут одной записью в порядке первого появления. Совпасть должны вид замечания,
путь с именем расширения при его наличии, строка, столбец, важность и текст до маскировки.
У EDT дополнительно совпадают код проверки и проект из таблицы (`project`).
Поле `source_set` называет проверяемый набор.
Замечания об объектах без точных координат и сообщения EDT без позиции или кода
остаются отдельными. Список `occurrences` содержит для каждого контекста его имя
`context` и число сообщений `count`. Если журнал не называет контекст, передаётся
`null`. Режимы команды его не подменяют.

Сводка содержит число разобранных сообщений `raw_messages` и число замечаний после
группировки `unique_issues`. Счётчики важности учитывают каждое исходное сообщение.
Если раннер сам добавил описание сбоя без разобранных сообщений, у него пустой
`occurrences`. Оно по-прежнему учитывается в `errors` и не входит в два новых счётчика.
Группировка сохраняет исходный журнал, код выхода и вердикт. Экспорт в SARIF (#19)
должен использовать эти же группы без повторного объединения.

**Что изменила версия 8.** У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)).

**Что изменила версия 7.** Общая квитанция `provider` получила необязательное поле `reason` (`whole` или `by_changes`) — почему цепочка умолчаний стоит в этом порядке. У этой команды поле допускается схемой, но не пишется: объём упорядочивает цепочку только у `push` и `pull` файловой базы ([правило](../use-cases/the-agent-leads-a-default-chain.md)).

**Что изменила версия 6.** Схема квитанции `provider` допускает необязательное поле
`endpoint` — точку входа сессии агента ([правило](a-session-receipt-names-its-endpoint.md)): тип квитанции
общий у всех команд. `check` через сессию агента не идёт, и в её ответе поля нет;
значения на проводе прежние.

## Пример

```json
{
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "provider_dispatched": true,
  "status": "issues_found",
  "exit_code": 1,
  "check_name": "designer-config",
  "issues": [
    {
      "kind": "module",
      "occurrences": [{"context": "Сервер", "count": 1}, {"context": "Тонкий клиент", "count": 1}],
      "path": "src/cf/CommonModules/Демо/Ext/Module.bsl",
      "line": 42,
      "column": 5,
      "severity": "ERROR",
      "message": "Переменная не определена (Значение)"
    }
  ],
  "summary": {
    "raw_messages": 2,
    "unique_issues": 1,
    "errors": 2,
    "warnings": 0,
    "info": 0
  },
  "duration_ms": 321,
  "platform_log_path": "build/logs/platform/syntax_designer-config_0.log"
}
```

Превью той же команды:

```json
{
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "provider_dispatched": false,
  "status": "planned",
  "exit_code": -1,
  "check_name": "designer-config",
  "issues": [],
  "summary": {
    "raw_messages": 0,
    "unique_issues": 0,
    "errors": 0,
    "warnings": 0,
    "info": 0
  },
  "duration_ms": 3,
  "message": "would run `/CheckConfig -ThinClient -Server` via /opt/1cv8/x86_64/8.3.27.1000/1cv8; configuration not checked"
}
```
