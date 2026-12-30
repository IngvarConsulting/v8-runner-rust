---
id: CTR.WIRE.QUALITY-RUN-DATA
version: 1
artifact: docs/schemas/command-data/quality-run.schema.json
check:
  - src/use_cases/quality/execution.rs::epf_step_deadline_is_distinct_from_client_timeout_and_cancellation
  - tests/cli_quality_run.rs::project_dependency_is_verified_without_installing_or_repairing
  - tests/cli_quality_run.rs::nested_refusal_does_not_print_a_second_envelope
  - tests/cli_quality_run.rs::unused_snapshot_is_not_created_and_native_results_have_identity
  - tests/cli_quality_run.rs::runner_rejects_interactive_protocols_before_claiming_workspace
  - tests/cli_quality_run.rs::deadline_waits_for_critical_restore_and_preserves_success
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_quality_run.rs::preview_validates_the_whole_graph_without_writes
  - tests/cli_quality_run.rs::unavailable_dependencies_only_block_their_branches
  - tests/cli_quality_run.rs::separates_findings_timeout_failure_and_finalization
  - tests/cli_quality_run.rs::analyzer_threshold_applies_after_filtering_unless_explicit
  - tests/cli_quality_run.rs::imports_fresh_sarif_even_on_zero_exit
---

# Ответ исполнителя плана

В ответе `quality run` поле `levels` содержит порядок групп независимых шагов.
В режиме `--dry-run` значения `report` и `summary` равны `null`. После исполнения
`report` указывает каталог отчёта, а `summary` содержит решение общего сборщика.
Заблокированные шаги сохраняют идентификатор зависимости в отчёте.
При отказе EPF шаг сохраняет причину из ответа `launch`. Таймер шага
отличается от таймаута ожидания клиента. Нулевой код выхода не заменяет
проверку свежего `epf_result`.

## Пример

```json
{"levels":[["prepare","lint"],["test"]],"report":null,"summary":null}
```
