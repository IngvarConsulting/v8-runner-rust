---
id: CTR.WIRE.LAUNCH-DATA
version: 10
artifact: docs/schemas/command-data/launch.schema.json
check:
  - src/use_cases/launch_app.rs::epf_wait_failure_is_distinct_from_cancellation
  - src/platform/epf_dialog.rs::security_warning_requires_the_requested_file_and_both_choices
  - src/platform/epf_dialog.rs::generic_denial_needs_matching_evidence
  - src/platform/epf_dialog/journal.rs::denial_is_specific_to_one_new_thin_session_and_right
  - tests/cli_launch.rs::thin_external_epf_wait_returns_structured_exit_and_artifacts
  - tests/cli_launch.rs::thin_external_epf_wait_timeout_terminates_client_group
  - src/use_cases/launch_app.rs::direct_managed_cluster_debug_reports_the_registered_ref
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_launch_debug.rs::a_debug_launch_preview_attaches_the_client_to_the_debug_server
  - tests/cli_launch_debug.rs::a_web_debug_preview_preserves_the_publication_url_and_replaces_old_debug_keys
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - tests/cli_launch.rs::an_epf_wait_interrupted_after_the_client_started_answers_in_its_form
  - tests/cli_launch.rs::thin_application_parameter_wait_preserves_values_without_execute
  - tests/cli_launch.rs::an_application_parameter_wait_interrupted_after_start_answers_in_its_form
  - tests/cli_launch.rs::thin_application_parameter_wait_timeout_terminates_client_group
  - src/domain/launch.rs::legacy_epf_wait_requires_its_string_identity_and_keeps_flat_shape
  - src/use_cases/client_mcp_readiness.rs::retains_last_tools_observation_after_reinitialize_failure_until_timeout
  - src/use_cases/client_mcp_readiness.rs::initialize_failure_before_any_tools_observation_reports_endpoint_error
  - src/use_cases/client_mcp_readiness.rs::newer_incomplete_tools_observation_replaces_the_previous_one
  - src/use_cases/client_mcp_readiness.rs::fresh_complete_tools_after_reinitialize_establish_readiness
  - src/use_cases/client_mcp_readiness.rs::cancellation_after_reinitialize_failure_keeps_observation_and_cancel_message
---

# `data` команды `launch`

Запуск клиента отчитывается тем, что именно будет запущено: программа и полный список
аргументов в `plan`, найденный исполняемый файл и то, откуда взялась платформа
(`platform_resolution.source`). Секреты в `plan` не попадают — это общее правило вывода, а
не свойство этой команды.

`pid` есть только у настоящего запуска; у превью он пуст, и `provider_dispatched: false`
говорит о том же вторым полем — вызывающему не приходится выводить факт запуска из
отсутствия значения.

**Что изменила версия 4.** Ожидание `--wait-for-exit`, прерванное уже после старта
клиента, отвечает этой формой: `ok: false`, `provider_dispatched: true` и
`external_epf_wait` с `exit_code: null` и `timed_out: false` — клиент не вышел, и срок не
истёк. Прежде такой отказ отвечал общей формой отказа.

`via` называет, каким из двух адресов цели открыта база: `connection` — административным,
`web` — клиентским. Поле есть у каждого режима, а не только у тонкого клиента, где есть
выбор: иначе его отсутствие пришлось бы толковать. `url` заполнен там, где адрес
клиентский, и пароль из userinfo в нём замаскирован.

Ожидание тонкого клиента с явным `--c=<value>` допускается без `--execute`.
В этом случае результат содержит `client_wait`: PID, код выхода, признак таймаута
и пути журналов; `execute_path` отсутствует. Пустая строка — явный параметр,
NUL отклоняется до запуска. Сочетание `--c` и `--execute <file.epf>` сохраняет
старое `external_epf_wait` с обязательным строковым `execute_path`. Два поля
ожидания одновременно не публикуются; preview и запуск без ожидания не содержат
ни одного. Оба варианта проходят один жизненный цикл ожидания, отмены и завершения
группы процессов. Прерванное после старта ожидание содержит выбранный вариант
с `exit_code: null`, `timed_out: false`, `provider_dispatched: true`.

**Что изменила версия 5.** Появилось `client_wait` — ожидание тонкого клиента
с `--c` без `--execute`.

**Что изменила версия 6.** Схема запрещает `external_epf_wait` и `client_wait`
в одном ответе (`not: {required: [...]}`): обещание выше теперь проверяет и форма.

**Что изменила версия 7.** Появилось `debug` — `{url}` сервера отладки, к которому клиент
подключён ключом `launch --debug <url>` (`INV.CLI.A-DEBUG-LAUNCH-ATTACHES-THE-ENTERPRISE-CLIENT`).
Без ключа поля нет.

**Что изменила версия 8.** `launch web --web-debug <URL>` отдаёт в `url` адрес веб-клиента
с параметрами отладки, а в `debug.url` — адрес сервера отладки для веб-клиента. У запуска
`provider_dispatched` означает передачу адреса системному обработчику. Регистрацию `WEBClient`
и срабатывание точки останова подтверждает подключённый отладчик.

## Наблюдение MCP

При ожидании MCP готовность подтверждает только свежий успешный `tools/list` с нужными инструментами. После неудачного ожидания `tools` и `missing_tools` описывают последний успешный ответ в этом ожидании: ошибки повторного `initialize` или `tools/list` сохраняют это диагностическое наблюдение и сообщение о недостающих инструментах. Новый успешный список заменяет предыдущий. Сохранённый список не доказывает текущую доступность endpoint и не даёт `ok: true`; отмена сохраняет собственный исход и сообщение. Если успешного списка ещё не было, сообщается ошибка доступности endpoint.

При прямом запуске клиента с `--debug` на управляемый кластер `debug.infobase_alias`
равен зарегистрированному имени базы из `Ref`.

**Что изменила версия 10.** Для EPF после старта обязательны `launch_status: "started"`
и `wait_status` (`exited`, `timed_out`, `cancelled`, `rejected`, `confirmation_required`, `wait_failed`).
Если ошибка наблюдения помешала подтвердить завершение клиента, раннер возвращает
`wait_failed` с `diagnostic.source: "process"` и `diagnostic.event: "wait_failed"`.
Статус `cancelled` требует подтверждённой отмены.
Старые ответы по-прежнему читаются. Старт и выход клиента не подтверждают результат EPF.
При подтверждённом отказе или запросе подтверждения Windows завершает группу до таймаута
без нажатия кнопок и изменения защиты. Ответ содержит `ok: false`, `provider_dispatched: true`,
`exit_code: null`, `timed_out: false` и `diagnostic` с источником, событием и причиной.
Диалог должен принадлежать клиенту, предупреждение должно называть запрошенный файл.
Для общей ошибки требуется подтверждение в журнале того же сеанса. При сомнениях,
включая чужие предупреждения и отсутствие отчёта, ожидание продолжается.

## Пример

```json
{
  "ok": true,
  "mode": "designer",
  "pid": null,
  "binary": "/opt/1cv8/bin/1cv8",
  "via": "connection",
  "platform_resolution": {
    "path": "/opt/1cv8/bin/1cv8",
    "version": null,
    "source": "explicit",
    "installation_root": "/opt/1cv8"
  },
  "provider_dispatched": false,
  "plan": {
    "program": "/opt/1cv8/bin/1cv8",
    "args": [
      "DESIGNER",
      "/DisableStartupDialogs",
      "/IBConnectionString",
      "File=build/ib"
    ]
  },
  "message": "Previewed конфигуратор via /opt/1cv8/bin/1cv8; client process not dispatched"
}
```
