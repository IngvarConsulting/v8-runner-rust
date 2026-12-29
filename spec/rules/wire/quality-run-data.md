---
id: CTR.WIRE.QUALITY-RUN-DATA
version: 1
artifact: docs/schemas/command-data/quality-run.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_quality_run.rs::preview_validates_the_whole_graph_without_writes
  - tests/cli_quality_run.rs::unavailable_dependencies_only_block_their_branches
  - tests/cli_quality_run.rs::separates_findings_timeout_failure_and_finalization
  - tests/cli_quality_run.rs::imports_fresh_sarif_even_on_zero_exit
---

# Ответ исполнителя плана

В ответе `quality run` поле `levels` содержит порядок групп независимых шагов.
В режиме `--dry-run` значения `report` и `summary` равны `null`. После исполнения
`report` указывает каталог отчёта, а `summary` содержит решение общего сборщика.
Заблокированные шаги сохраняют идентификатор зависимости в отчёте.

## Пример

```json
{"levels":[["prepare","lint"],["test"]],"report":null,"summary":null}
```
