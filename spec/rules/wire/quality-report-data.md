---
id: CTR.WIRE.QUALITY-REPORT-DATA
version: 1
artifact: docs/schemas/command-data/quality-report.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_quality.rs::reports_every_step_and_keeps_partial_decisions
  - tests/cli_quality.rs::imports_native_and_filtered_results_without_double_counting
  - tests/cli_quality.rs::native_checks_distinguish_preview_issues_and_tool_errors
---

# Сводка Quality Gate

Команда `quality report` возвращает в `data` итог прогона и счётчики из той же
модели, из которой строятся HTML, JSON и Markdown. Каждому шагу плана соответствует
один статус выполнения. Строка анализатора не увеличивает число шагов.
Отсутствие обязательного результата даёт `incomplete` даже при нарушении порога
в другом шаге. Все нарушения и причины сохраняются в деталях.

## Пример

```json
{
  "run_id": "build-42",
  "decision": "fail",
  "duration_ms": 250,
  "statuses": {"completed": 2},
  "tests": 0,
  "findings": 1,
  "unavailable": 0
}
```
