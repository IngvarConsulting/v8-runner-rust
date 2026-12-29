---
id: CTR.WIRE.REPORT-ALLURE-DATA
version: 1
artifact: docs/schemas/command-data/report-allure.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_report_allure.rs::empty_plan_and_missing_required_results_are_distinct
  - tests/cli_report_allure.rs::rejects_broken_inputs_without_publishing
  - tests/cli_report_allure.rs::real_allure_keeps_retries_steps_attachments_and_history
---

# `data` команды `report allure`

`generated` в `data.status` означает, что новый каталог содержит сайт и историю.
`skipped` означает, что в сохранённом плане нет тестов и пакет не объявляет
результатов. Копия плана содержит `allure: true` только при готовом сайте.
При потере обязательных результатов команда возвращает ошибку и добавляет
в копию плана обязательный шаг со статусом `unfinished`. Предыдущая история
остаётся входом только для чтения.

## Пример

```json
{"status":"generated"}
```
