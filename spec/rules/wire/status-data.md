---
id: CTR.WIRE.STATUS-DATA
version: 8
artifact: docs/schemas/command-data/status.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_status.rs::status_without_deep_starts_no_platform
  - tests/cli_infobase_owner.rs::status_without_deep_names_the_live_holders_without_the_platform
  - tests/cli_status.rs::status_names_a_load_without_apply
  - tests/cli_status.rs::status_deep_predicts_the_push_generation_check
  - tests/cli_status.rs::status_deep_without_a_platform_answers_null_with_a_reason
  - tests/cli_extensions.rs::cluster_designer_names_are_used_by_status_and_extension_upload
  - tests/cli_status.rs::status_and_push_name_how_the_changes_were_found
  - tests/cli_live_agent_portable.rs::status_deep_reports_reusing_the_generation_agent
---

# `data` команды `status`

Источник состава в `detection` принимает `{"path":"project"}` или `{"path":"scan"}`.
При явном отказе поставщика дать версию у `scan` указано `reason=project_unavailable`.
Для самостоятельной проверки EDT допустимо `edt_format`. Без анализа поле набора равно `null`.


Форма отвечает о каждой базе ответа — выбранной или, у `--all`, о каждой объявленной в
местном слое — тем, что раннер о ней помнит: адрес без учётных данных, признак нового
владельца и по набору конфигурации и расширений — назначение (`purpose`, как ключ `type`
проекта: `CONFIGURATION` или `EXTENSION`), память о базе (`memory`), запись журнала
поколений (`recorded`) и число файлов каталога, изменившихся с последнего чтения
(`changed_files`; `null` — сравнить не с чем) и каким путём эти изменения найдены
(`detection`; `null` — изменений не искали). У файловой базы есть и `holders` — живые копии
из метки владельца: эта и другие, которых команда записи не сменила бы как ушедших. Метку
раннер читает без платформы, поэтому поле есть и без `--deep`.

У `--deep` к набору добавляется `base`: поколение, которое ответил исполнитель `push`, и его
сверка с записью — `unchanged`, `moved_ahead`, `other_tool`, `no_record` или `no_answer`. К базе
добавляются `extensions` — состав расширений базы рядом с наборами проекта, у
расширения-инструмента клиентского MCP `tool: true`. Без `--deep` этих полей нет. Что платформа не
ответила, форма называет `null` с причиной в `reason`, а не отказом команды.

У подготовленного исполнителя поколения есть верхнеуровневая квитанция `provider`. Она
включает `endpoint.live`, если поколение спрашивал управляемый агент, и отражает завершение
именно этой сессии. При отказе выбора или подготовки исполнителя и без `--deep` поля нет.
`extensions.provider` описывает исполнителя списка расширений. Если состав прочитал агент поколения
в своей сессии, это агент с той же точкой входа
([правило](../use-cases/the-generation-agent-lists-the-extensions.md)).
Поле добавлено в версию 6 до выпуска 0.17.

**Что изменила версия 7.** `holders` приходит у файловой базы и без `--deep`, и у `--all` — у
каждой файловой базы. Список `holders.owners` называет только живые копии — с тем же отбором,
что у проверки записи: запись ушедшей копии (её каталога нет, она больше не объявляет базу
или выступает названной копией) в список не входит, хотя в метке ещё лежит. У записи новое
обязательное поле `this_machine`: хеш идентификатора машины в метке — хеш этой машины;
`false` — другая машина или машина без идентификатора и имени хоста. У `this_copy: true` оно
всегда `true`. Ту же запись несёт предупреждение `infobase_of_another_copy` конверта
(`CTR.WIRE.COMMAND-ENVELOPE` версии 6).

**Что изменила версия 6.** Общая квитанция `provider` получила необязательное поле `reason` (`whole` или `by_changes`) — почему цепочка умолчаний стоит в этом порядке. У этой команды поле допускается схемой, но не пишется: объём упорядочивает цепочку только у `push` и `pull` файловой базы ([правило](../use-cases/the-agent-leads-a-default-chain.md)). Код и род отказа `no_memory` в этой версии называются `untracked_base`. У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)). У набора новое обязательное поле `detection`: `path` — `git` (изменения назвал git), `git+fsmonitor` (git, которому о файлах сообщает демон `core.fsmonitor` репозитория) или `scan` (раннер прочёл файлы сам), и у `scan` — `reason`: `no_repository`, `submodule`, `nested_repository`, `sha256_repository`, `bytes_memory`,
`git_failed` или `edt_format` ([правило](../use-cases/changes-are-detected-on-demand.md)). Отказ `source_set_ignored_by_git` ([правило](../use-cases/git-does-not-select-sources.md)) формы не меняет: он едет в конверте.

**Что изменила версия 5.** У расширения из пакетного списка Конфигуратора `active: null`.
Имя из списка участвует в сопоставлении с наборами проекта.

**Что изменила версия 4.** У записи `recorded` новое обязательное поле `applied`: `false` —
набор загружен без применения к конфигурации базы данных (`push --no-apply` или отказ
применения), и `apply` ещё не прошёл
([правило](../use-cases/a-load-without-apply-is-remembered-as-unapplied.md)).

**Что изменила версия 3.** У `base` новые поля: `unapplied` — есть ли в базе непринятое
(основная конфигурация, у набора расширения — само расширение, отличается от конфигурации
базы данных), `true`, `false` или `null`, и `unapplied_reason` — почему `null`
([правило](../cli/status-deep-names-the-unapplied.md)).

**Что изменила версия 2.** Копия в `holders.owners` — ровно `project`, `host`, `since` и
`this_copy`.

## Пример

```json
{
  "deep": true,
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "infobases": [
    {
      "name": "origin",
      "selected": true,
      "kind": "file",
      "address": "file:/srv/ib/demo",
      "new_owner_since": null,
      "source_sets": [
        {
          "name": "main",
          "purpose": "CONFIGURATION",
          "memory": "remembered",
          "recorded": {
            "token": "1111111111111111111111111111111111111111",
            "tool": "designer",
            "after": "build",
            "applied": true,
            "recorded_at": "2026-10-06T10:00:00+00:00"
          },
          "changed_files": 3,
          "detection": {"path": "project"},
          "base": {
            "tool": "designer",
            "token": "2222222222222222222222222222222222222222",
            "comparison": "moved_ahead",
            "unapplied": false
          }
        }
      ],
      "extensions": {
        "provider": {"selected": "ibcmd", "origin": {"kind": "default"}},
        "installed": [{"name": "Patch_007", "active": true, "source_set": null, "tool": false}],
        "missing_in_base": []
      },
      "holders": {
        "marker": "/srv/ib/.demo.v8-runner.owners.json",
        "owners": [
          {
            "project": "/home/dev/demo",
            "host": "dev-box",
            "since": "2026-10-01T09:00:00Z",
            "this_copy": true,
            "this_machine": true
          }
        ]
      }
    }
  ],
  "duration_ms": 4210
}
```
