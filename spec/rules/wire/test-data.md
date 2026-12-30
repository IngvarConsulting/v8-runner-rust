---
id: CTR.WIRE.TEST-DATA
version: 13
artifact: docs/schemas/command-data/test.schema.json
check:
  - tests/cli_infobase_cross_platform.rs::test_export_empty_va_selection_keeps_the_report
  - src/use_cases/run_tests/session.rs::empty_selection_and_suite_error_have_distinct_file_outcomes
  - src/use_cases/run_tests/session.rs::fail_fast_empty_suite_is_blocked
  - src/use_cases/run_tests/session.rs::handler_failure_survives_missing_execution_log
  - src/use_cases/run_tests/session.rs::ordered_skips_need_junit_and_cannot_replace_first_run
  - src/use_cases/run_tests/session.rs::interrupted_file_comes_from_the_last_started_feature
  - src/use_cases/run_tests/session.rs::passing_suite_requires_observed_client
  - src/use_cases/run_tests/session/journal.rs::other_error_cannot_identify_a_handler_or_confirm_success
  - src/use_cases/run_tests/session/journal.rs::first_run_requires_both_observations
  - src/use_cases/run_tests.rs::export_requires_the_original_report_even_for_allure_only
  - src/use_cases/run_tests.rs::allure_suite_problems_are_fixtures_not_extra_cases
  - tests/cli_infobase_cross_platform.rs::test_exports_full_reports_in_one_run_for_both_engines
  - tests/cli_infobase_cross_platform.rs::test_export_rejects_invalid_reports_and_preserves_existing_files
  - tests/cli_infobase_cross_platform.rs::test_export_parallel_platforms_and_retries
  - tests/cli_infobase_cross_platform.rs::test_export_native_allure_for_both_engines
  - tests/cli_infobase_cross_platform.rs::test_export_rejects_incomplete_native_batches_before_publication
  - tests/cli_infobase_cross_platform.rs::test_export_distinguishes_empty_selection_and_timeout
  - src/use_cases/run_tests.rs::junit_rejects_a_different_run_at_the_original_path
  - src/use_cases/run_tests.rs::junit_rechecks_the_parsed_report_before_retention
  - src/use_cases/run_tests.rs::junit_does_not_read_or_publish_a_hard_link_to_another_report
  - tests/cli_infobase_cross_platform.rs::yaxunit_reports_owned_tags_and_reruns_the_exact_case_context
  - tests/cli_infobase_cross_platform.rs::yaxunit_retains_the_native_junit_only_when_requested_on_success
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_test.rs::test_all_full_json_returns_report_without_loading_sources
  - tests/cli_test.rs::yaxunit_full_keeps_cases_and_suite_problems_on_a_red_run
  - tests/cli_test.rs::yaxunit_distinguishes_an_empty_selection_from_unusable_junit
  - src/use_cases/run_tests/helpers.rs::a_cancelled_run_is_classified_by_where_it_stopped
  - src/use_cases/run_tests.rs::run_tests_reports_cancelled_execution_before_first_safe_point
---

# `data` команды `test`

**Что изменила версия 11.** У `test yaxunit` и `test va` один запуск даёт
по запросу `--junit-dir` исходный XML и по `--allure-dir` результаты Allure из
полного отчёта до сокращения вывода. Ключи независимы. Без указания области
с ключом выгрузки YaXUnit запускает все тесты. Файлы добавляются в каталоги
под уникальными именами. При неподтверждённом JUnit результаты не публикуются.

**Что изменила версия 13.** При выгрузке Allure поле `allure_source` содержит
`native`, если результаты движка согласованы с JUnit по тестам, попыткам и
статусам (`failure → failed`, `error → broken`, `skipped → skipped`, успех → `passed`).
Сохраняются наборы, шаги, история и доступные вложения. Если вложение
недоступно, его ссылку исключают с предупреждением. При отсутствии,
повреждении или расхождении нативных результатов раннер формирует Allure
из JUnit (`generated`). Ошибки уровня набора сохраняются в фикстурах сгенерированного отчёта.
Причины попадают в `warnings` и `diagnostics` и не меняют
код завершения. Без выгрузки Allure поле отсутствует.

После уборки успешного запуска в `retained_paths` остаются только запрошенные
`junit_xml` (файл) и `allure_results` (каталог). При сохранении каталога
прогона сохраняются и прежние пути диагностики. Если запрошены и
`--retain-junit`, и `--junit-dir`, `junit_xml` указывает на выгруженную копию.
При валидном отчёте с падениями оба движка во всех режимах возвращают
`test_failures`, в том числе при ненулевом коде клиента. Код остаётся в диагностике.
Ошибки набора учитываются отдельно от числа тестов.

**Что изменила версия 10.** Команда запускает тесты на готовой ИБ. В ответе нет шага `build` и ошибки `build_failed`. Результат обновления ИБ возвращает отдельный `push`.

Самая крупная форма раннера: она несёт и разобранный отчёт прогона, и исход исполнения,
и пути удержанных артефактов. `error_kind` закрыт перечислением — по нему вызывающий
отличает упавшие тесты от неподнявшейся базы, не разбирая текст.

Форму проверяют прогоны CLI с фикстурой платформы и сверка с сериализуемым типом.

Отмена отвечает `status: cancelled`, записью о прерывании и ошибкой `cancelled` в
`execution.errors[]` с тем же текстом; `error_kind` ответа пуст, потому что отмена не вид
ошибки теста. Прогон, который отмена не
дала запустить, называется `command_boundary`, а не `run`: `run` — только прогон, снятый после
запуска.

Снятый прогон, конец которого не подтверждён, отвечает `error_kind:
enterprise_end_unconfirmed` со статусом `failed`, а не отменой и не истёкшим пределом.

**Что изменила версия 5.** В `error_kind` добавлено значение `enterprise_end_unconfirmed`.
Отмена по-прежнему пишет в `execution.errors[]` ошибку с кодом `cancelled` — тем же, что
отмена в конверте.

**Что изменила версия 6.** У выбранного прогона YaXUnit `target` принимает также
`{"procedure":{"module":"Модуль","name":"Процедура"}}` и
`{"rerun":{"tests":["Модуль.Процедура"]}}`.
`--source-set` ограничивает запуск выбранным расширением.
Режим `--full` и запуск с `--source-set` передают все случаи в `report`, в том числе при красном результате.
`report.suites[]` сохраняет имя, `package`, `class_name` из атрибута JUnit `classname`,
нативный `context`, длительность в миллисекундах, случаи и ошибки набора в `problems`. Случаи различают
статусы `FAILED` и `ERROR`, сохраняя имя, класс, время, сообщение и трассу.
Валидный отчёт Vanessa или YaXUnit без выбранных тестов и без ошибок набора возвращает
`error_kind: no_tests_selected` при нормальном завершении клиента. Отсутствующий,
пустой и битый отчёты сохраняют отдельные коды `junit_not_produced`, `junit_empty`
и `junit_malformed`. Для повтора YaXUnit используйте `cases[].class_name` как
нативное `Модуль.Метод`. `name` может содержать пользовательский заголовок
или параметры. Нативный фильтр повторяет метод в выбранном контексте со
всеми его строками параметров.

**Что изменила версия 7.** `test yaxunit --retain-junit` сохраняет каталог
успешного прогона для всех областей запуска. `data.retained_paths.run_dir` и
`data.retained_paths.junit_xml` доступны после итогового ответа, в том числе при
`--events -`. XML остаётся в исходном виде. Вызывающая сторона может убрать
только этот каталог после чтения отчёта. Остальные поля `retained_paths`
называют обычные места артефактов и не гарантируют наличие каждого файла.
Обычный успешный прогон по-прежнему удаляет свой каталог. Неуспешные прогоны
сохраняют прежнее поведение.

**Что изменила версия 8.** `report.suites[].tags` и `report.suites[].cases[].tags`
сохраняют свои значения `property name="tag"` из JUnit в порядке отчёта.
Пустые списки опускаются. `cases[].context` сохраняет атрибут `testcase/@context`.
Для повтора допишите контекст теста через точку к `class_name`. Если контекста
теста нет, используйте контекст набора, когда он указан.

**Что изменила версия 9.** Если путь JUnit не принадлежит текущему прогону или
недоступен для проверки, `retained_paths.junit_xml` опускается. Остальные пути
для диагностики остаются доступны, пока каталог принадлежит запуску. При замене
самого каталога раннер не выдаёт его артефакты и не удаляет его. Успешный `test yaxunit --retain-junit`
по-прежнему возвращает путь своего отчёта.

## Пример

```json
{
  "ok": true,
  "target": "all",
  "mode": "compact",
  "diagnostics": [],
  "report": {
    "summary": {
      "total": 12,
      "passed": 12,
      "failed": 0,
      "skipped": 0,
      "errors": 0
    },
    "suites": [
      {
        "name": "ОбщийМодуль.ДемоТесты",
        "duration_ms": 184,
        "cases": [
          {
            "name": "ТестСложения",
            "status": "PASSED",
            "duration_ms": 12
          }
        ]
      }
    ],
    "extracted_errors": []
  },
  "execution": {
    "status": "succeeded",
    "diagnostics": [],
    "errors": []
  }
}
```

В упорядоченном сеансе Vanessa поле `files` содержит имена и результаты файлов в заданном порядке.
Для встроенной проверки `first_run` передаёт исход, признаки закрытия окна заполнения и готовности интерфейса, источник подтверждения и безопасную диагностику обработчика. Без готового интерфейса предыдущий успех не подтверждает повторный запуск. В обычном режиме оба поля отсутствуют.

В `files` штатный пропуск всех случаев файла по JUnit обозначается `skipped`
и сам по себе не проваливает пакет. Обязательный `first-run` пропустить нельзя.
Файл без свидетельства выполнения получает `blocked`. При прерывании без JUnit
последний начатый файл получает `failed`, ранее начатые получают `unknown`.
Подтверждённая ошибка обработчика сохраняется даже при неполном отчёте.
Успех запущенных тестов требует подтверждения принадлежности TestClient
и его завершения. При неподтверждённом завершении исходная ошибка или отмена
сохраняется, а успешный запуск получает техническую ошибку.
