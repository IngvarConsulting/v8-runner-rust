---
id: CTR.WIRE.PUSH-DATA
version: 10
artifact: docs/schemas/command-data/push.schema.json
check:
  - tests/cli_linked_launch.rs::guarded_push_pins_the_route_but_allows_exclusive_database_access
  - tests/cli_linked_launch.rs::guarded_push_rechecks_the_file_even_when_the_generation_matches
  - tests/cli_linked_launch.rs::guarded_push_refuses_a_new_generation_in_the_same_file
  - tests/cli_linked_launch.rs::guarded_push_stops_on_replacement_after_import
  - tests/cli_linked_launch.rs::guarded_push_keeps_the_import_when_the_pre_apply_read_fails
  - tests/cli_linked_launch.rs::guarded_push_reports_no_write_when_windows_rejects_the_import_command_line
  - tests/cli_linked_launch.rs::guarded_push_requires_specific_permission_for_a_previous_load
  - tests/cli_linked_launch.rs::guarded_push_never_reports_no_write_on_a_late_failure
  - tests/cli_linked_launch.rs::guarded_push_checks_the_final_plan_and_even_a_completed_merge
  - tests/cli_linked_launch.rs::guarded_push_consumes_scope_before_history_and_keeps_the_route_pinned
  - tests/cli_linked_launch.rs::simultaneous_attempts_with_one_receipt_start_one_client
  - tests/cli_linked_launch.rs::moving_a_receipt_to_another_attempt_cannot_authorize_launch
  - src/use_cases/linked_launch.rs::a_stale_build_record_cannot_confirm_another_application
  - tests/cli_linked_launch.rs::preview_and_later_source_edits_preserve_one_launch_of_the_applied_version
  - tests/cli_linked_launch.rs::another_base_or_a_changed_generation_invalidates_the_receipt
  - tests/cli_linked_launch.rs::incompatible_preparation_is_refused_before_import
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - tests/mcp_stdio.rs::mcp_stdio_tools_answer_in_the_forms_of_their_commands
  - tests/cli_apply.rs::a_push_without_apply_loads_and_apply_applies_it
  - tests/contract_receipt.rs::a_file_base_picks_the_executor_by_the_size_of_the_operation
  - tests/cli_status.rs::status_and_push_name_how_the_changes_were_found
  - tests/cli_apply_sessions.rs::force_nobody_held_names_no_terminated_sessions
---

# `data` команды `push`

Источник состава в `detection` принимает `{"path":"project"}` или `{"path":"scan"}`.
При явном отказе поставщика дать версию у `scan` указано `reason=project_unavailable`.
Для самостоятельной проверки EDT допустимо `edt_format`. Без анализа поле отсутствует.


Сборка идёт по наборам исходников, и форма отчитывается по каждому: какой набор, каким
режимом загружен и почему. Режим выбирают правила частичной загрузки, а не вызывающий,
поэтому `mode` в ответе — решение раннера, и в нём же его причина.

Инструмент MCP `build_project` отвечает этой же формой: поверхность MCP не повторяет CLI,
но предмет команды у них один.

**Что изменила версия 7.** Строки `sessions.terminated` используют общую с `sessions list` запись. Временный RAS отмечается `sessions.managed_ras: true`.

**Что изменила версия 6.** У квитанции исполнителя в `endpoint` управляемого агента новое поле `live`: взяла ли команда уже живого агента (`reused`), его держатели (`holders`), остался ли он жить (`kept`) и почему нет (`reason`) ([правило](a-receipt-says-whether-the-agent-was-live.md)). Новое необязательное поле `detection`: по имени каждого набора, изменения которого команда разбирала, — каким путём они найдены, той же формой, что у `status` (`path` — `git`, `git+fsmonitor` или `scan`, у `scan` — `reason`). Поля нет, когда команда изменений не разбирала: полная отправка, отказ до разбора ([правило](../use-cases/changes-are-detected-on-demand.md)). В той же версии — необязательное поле `sessions`: исход `--sessions force` — завершённые сеансы `terminated` из списка до завершения, блокировка начала сеансов `lock` и `message_delivered`; без `force` поля нет ([правило](../cli/apply-sessions-governs-foreign-sessions.md)).

**Что изменила версия 5.** Квитанция `provider` получила необязательное поле `reason` — почему
цепочка умолчаний стоит в этом порядке: `whole` — каждый набор команды идёт целиком, и первым
стоит `ibcmd`; `by_changes` — хоть один набор идёт по изменившемуся или выборкой, и первым
стоит агент ([правило](../use-cases/the-agent-leads-a-default-chain.md)). Поле есть только у
умолчания файловой базы, которое раннер упорядочил по объёму; у ключа `providers.*`, у кластера,
автономного сервера и подключённого агента его нет. Прежде объём выбор не менял.

**Что изменила версия 4.** У шага новое обязательное поле `applied`: дошёл ли он до
конфигурации базы данных — загруженное применено или применено непринятое прежней загрузки.
`false` у пропуска, который ничего не применил, у превью, `push --no-apply` и у отказа
([правило](../cli/apply-is-a-separate-step.md)). Прежде применение было неотделимо от загрузки, и
поле не требовалось.

**Что изменила версия 3.** Квитанция `provider` получила необязательное поле
`endpoint` — точку входа сессии агента, через которую шло исполнение: `mode`
(`managed`, `attached` или `gate`) и `address` — `host:port` подключения без учётных
данных. Поле есть, только когда команда открыла сессию агента; у процесса платформы,
у превью и у отказа до подключения его нет ([правило](a-session-receipt-names-its-endpoint.md)). Прежде квитанция
точку входа не называла.

## Пример

```json
{
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "ok": true,
  "provider_dispatched": false,
  "duration_ms": 1,
  "steps": [
    {
      "source_set": "main",
      "mode": "full",
      "ok": true,
      "applied": false,
      "message": "full load selected by partial-load rules; planned, Designer not dispatched",
      "duration_ms": 0
    }
  ]
}
```

## Связанный запуск

Только успешный `push --prepare-launch` возвращает непустую строку
`data.launch_receipt`. Без запроса, в MCP, при отказе и в превью поле отсутствует.
Подготовка требует JSON и исключает полную, принудительную и отложенную загрузку.
До записи проверить единственного владельца, прежнюю память, исполнителя,
поколение и область одной основной конфигурации без установки Client MCP.

Если после применения сохранилась прежняя запись поколения, отказать в выдаче ссылки.
Ссылка относится к одной рабочей копии, именованной файловой ИБ и применённой
версии. Срок действия пять минут. Только прямой `launch thin --after-push <id>`
с этой целью может использовать ссылку. Превью её не расходует. При исполнении
раннер исключает повтор и до запуска подтверждает применение. Редактирование
исходников после загрузки не меняет уже применённую версию. При отказе нельзя
автоматически повторять запись или переходить к безусловному запуску.

## Явная область связанной загрузки

Только по `--require-scope-stdin` сверять [кадр push_scope v1](../../../docs/CAPABILITIES.md#допуск-связанной-загрузки)
до обмена историей. Удерживать проверенные файлы настроек и каталоги до конца команды.
Файл `1Cv8.1CD` открывать только для сверки. До импорта и применения проверять
его идентичность по исходному кадру, закрывать дескриптор перед вызовом платформы.
Сверять поколение с записью перед импортом и применением прежней загрузки.
После нового импорта сверять поколение основной конфигурации до и после применения.
Перед выдачей ссылки снова проверять файл. Обнаруженная замена исключает ссылку
и дальнейшие записи в базу, даже если у копии то же поколение.
Сверять владельца, память без слияния, поколение, исполнителя и разрешение
на фактическое действие. Отказывать до изменения ИБ при предупреждении подготовки,
смене цели и выходе за область. Не выдавать ссылку после предупреждения.
Только до начала изменения допустим `scope_outcome=no_write` с обязательным
`scope_reason`. При подтверждённом применении сохранять `known_effect`,
при неопределённом итоге — `unknown`. Отсутствие ссылки не доказывает отказ до записи.
Обычные вызовы и MCP сохраняют прежний ответ.
