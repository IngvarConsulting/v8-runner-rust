---
id: CTR.WIRE.QUALITY-REPORT-DATA
version: 1
artifact: docs/schemas/command-data/quality-report.schema.json
check:
  - tests/cli_quality.rs::strict_sarif_binding_keeps_the_expected_driver_failure_and_independent_results
  - tests/cli_quality.rs::epf_import_handles_legacy_wait_and_rejects_untrusted_exit_data
  - tests/cli_quality.rs::analysis_rollback_never_reuses_a_filtered_index_or_a_foreign_set
  - tests/cli_quality.rs::masked_command_names_remain_distinct_in_saved_model
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_quality.rs::reports_every_step_and_keeps_partial_decisions
  - tests/cli_quality.rs::imports_native_and_filtered_results_without_double_counting
  - tests/cli_quality.rs::shared_sarif_isolates_failed_invocations_and_empty_exclusions
  - tests/cli_quality.rs::report_checks_command_identity_and_external_metrics
  - tests/cli_quality.rs::native_checks_distinguish_preview_issues_and_tool_errors
---

# Сводка Quality Gate

Команда `quality report` возвращает в `data` итог прогона и счётчики из той же
модели, из которой строятся HTML, JSON и Markdown. Каждому шагу плана соответствует
один статус выполнения. Строка анализатора не увеличивает число шагов.
Отсутствие обязательного результата даёт `incomplete` даже при нарушении порога
в другом шаге. Все нарушения и причины сохраняются в деталях.

Неуспешный вызов анализатора не удовлетворяет обязательной проверке.
Чужая команда не добавляет счётчики. В дерево попадают только замечания
из завершённых проверок после исключений.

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
