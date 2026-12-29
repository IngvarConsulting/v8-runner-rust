---
id: CTR.WIRE.STATUS-DATA
version: 10
artifact: docs/schemas/command-data/status.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_status.rs::status_queries_every_declared_base_and_keeps_local_changes_without_a_platform
  - tests/cli_status.rs::status_preserves_memory_and_omits_ownership
  - tests/cli_status.rs::status_names_a_load_without_apply
  - tests/cli_status.rs::status_predicts_the_push_generation_check
  - tests/cli_status.rs::status_without_a_platform_answers_null_with_a_reason
  - tests/cli_extensions.rs::cluster_designer_names_are_used_by_status_and_extension_upload
  - tests/cli_status.rs::status_and_push_name_how_the_changes_were_found
  - tests/cli_live_agent_portable.rs::status_reports_reusing_the_generation_agent
  - tests/cli_live_agent_portable.rs::status_checks_the_loaded_extension_by_its_metadata_name
---

# `data` команды `status`

Источник состава в `detection` принимает `{"path":"project"}` или `{"path":"scan"}`.
При явном отказе поставщика дать версию у `scan` указано `reason=project_unavailable`.
Для самостоятельной проверки EDT допустимо `edt_format`. Без анализа поле набора равно `null`.


Массив `infobases` содержит все объявленные базы или одну, указанную через
`--infobase`. Признак `selected` отмечает явно выбранную ИБ или `origin` при её наличии.
У каждой ИБ указан адрес без учётных данных. По каждому набору конфигурации и расширений — назначение (`purpose`, как ключ `type`
проекта: `CONFIGURATION` или `EXTENSION`), память о базе (`memory`), запись журнала
поколений (`recorded`) и число файлов каталога, изменившихся с последнего чтения
(`changed_files`; `null` — сравнить не с чем) и каким путём эти изменения найдены
(`detection`; `null` — изменений не искали).

В `base` каждого набора указаны поколение от исполнителя проверки и результат сверки
с журналом — `unchanged`, `moved_ahead`, `other_tool`, `no_record` или `no_answer`.
Для расширений [проверяют загруженную версию](../cli/status-predicts-the-push-generation-check.md)
даже при отсутствии изменений на диске.
Состав расширений каждой базы представлен в `extensions`. У расширения-инструмента
клиентского MCP стоит `tool: true`. Если ответа нет, значение равно `null`,
а причина указана в `reason`.

Квитанция `infobases[].provider` появляется, когда исполнитель поколения подготовлен.
При проверке файлового main инструментом записи `base.tool` называет читателя
этого набора, а `provider` относится к выбранному исполнителю команды.
У управляемого агента `endpoint.live` отражает завершение сессии именно этой базы.
`extensions.provider` описывает исполнителя списка расширений. Если состав прочитал агент поколения
в своей сессии, это агент с той же точкой входа
([правило](../use-cases/the-generation-agent-lists-the-extensions.md)).

**Что изменила версия 10.** Удалены `deep`, `base.unapplied` и `base.unapplied_reason`.
Квитанция поколения относится к каждой базе отдельно. `recorded.applied` по-прежнему
отражает запись журнала.

**Что изменила версия 9.** Из ответа убраны сведения о владении файловой ИБ.

**Что изменила версия 6.** Общая квитанция `provider` получила необязательное поле `reason` (`whole` или `by_changes`) — почему цепочка умолчаний стоит в этом порядке. У этой команды поле допускается схемой, но не пишется: объём упорядочивает цепочку только у `push` и `pull` файловой базы ([правило](../use-cases/the-agent-leads-a-default-chain.md)). Код и род отказа `no_memory` в этой версии называются `untracked_base`. У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)). У набора новое обязательное поле `detection`: `path` — `git` (изменения назвал git), `git+fsmonitor` (git, которому о файлах сообщает демон `core.fsmonitor` репозитория) или `scan` (раннер прочёл файлы сам), и у `scan` — `reason`: `no_repository`, `submodule`, `nested_repository`, `sha256_repository`, `bytes_memory`,
`git_failed` или `edt_format` ([правило](../use-cases/changes-are-detected-on-demand.md)). Отказ `source_set_ignored_by_git` ([правило](../use-cases/git-does-not-select-sources.md)) формы не меняет: он едет в конверте.

**Что изменила версия 5.** У расширения из пакетного списка Конфигуратора `active: null`.
Имя из списка участвует в сопоставлении с наборами проекта.

**Что изменила версия 4.** У записи `recorded` новое обязательное поле `applied`: `false` —
набор загружен без применения к конфигурации базы данных (`push --no-apply` или отказ
применения), и `apply` ещё не прошёл
([правило](../use-cases/a-load-without-apply-is-remembered-as-unapplied.md)).

## Пример

```json
{
  "infobases": [
    {
      "name": "origin",
      "selected": true,
      "kind": "file",
      "provider": {"selected": "designer", "origin": {"kind": "default"}},
      "address": "file:/srv/ib/demo",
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
            "comparison": "moved_ahead"
          }
        }
      ],
      "extensions": {
        "provider": {"selected": "ibcmd", "origin": {"kind": "default"}},
        "installed": [{"name": "Patch_007", "active": true, "source_set": null, "tool": false}],
        "missing_in_base": []
      }
    }
  ],
  "duration_ms": 4210
}
```
