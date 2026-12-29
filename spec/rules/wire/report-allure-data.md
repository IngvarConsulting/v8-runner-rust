---
id: CTR.WIRE.REPORT-ALLURE-DATA
version: 1
artifact: docs/schemas/command-data/report-allure.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_report_allure.rs::empty_plan_and_missing_required_results_are_distinct
  - tests/cli_report_allure.rs::rejects_broken_inputs_without_publishing
  - tests/cli_report_allure.rs::retries_cannot_replace_a_planned_case
  - tests/cli_report_allure.rs::site_requires_its_own_result_files
  - tests/cli_report_allure.rs::damaged_trends_prevent_publication
  - tests/cli_report_allure.rs::real_allure_keeps_planned_cases_and_rolling_trends
  - tests/cli_report_allure.rs::damaged_history_cannot_replace_a_successful_run
  - tests/cli_report_allure.rs::platform_versions_remain_distinct_without_parameters
  - tests/cli_report_allure.rs::native_results_without_history_id_warn_once
  - tests/cli_report_allure.rs::real_allure_keeps_retries_steps_attachments_and_history
---

# `data` команды `report allure`

`generated` в `data.status` означает, что новый каталог содержит сайт и историю.
`skipped` означает, что в сохранённом плане нет тестов и пакет не объявляет
результатов. Копия плана содержит `allure: true` только при готовом сайте.
При потере обязательных результатов команда возвращает ошибку и добавляет
в копию плана обязательный шаг со статусом `unfinished`. Предыдущая история
остаётся входом только для чтения.

Каждая запись `cases` требует отдельного совпадения по имени и статусу
(`ERROR` соответствует `broken`). Повторы одного теста не заменяют другой.
Для пакета `site` того же прогона и ревизии нужны соседний с планом каталог
`allure-results` и точный набор имён файлов результатов из манифеста.
Переданные серии результатов, повторов, длительности и категорий должны
сохранить данные до 19 последних точек после добавления нового запуска.
При повреждении серии или потере этих данных раннер не публикует сайт.

Разные `historyId` сохраняют результаты разных версий платформы раздельно,
даже если в пакете нет параметров. До публикации раннер проверяет структуру
записей `history.json` и рост `statistic.total` для каждого `historyId` текущего
запуска. Счётчики остальных тестов должны сохраниться. При повреждении списка `items` или сбросе счётчика сайт не публикуется.

Без `historyId` команда сохраняет отчёт и один раз предупреждает о количестве
таких результатов в `warnings` или текстовом выводе.

## Пример

```json
{"status":"generated"}
```
