---
id: CTR.WIRE.ANALYSIS-DATA
version: 1
artifact: docs/schemas/command-data/analysis.schema.json
check:
  - tests/cli_analysis.rs::analysis_filters_only_unambiguous_modules_in_the_selected_set
  - tests/cli_analysis.rs::analysis_retains_success_when_another_input_fails
  - src/command_data.rs::generated_command_data_schemas_are_current
---
# Отчёты анализа

`analysis run` и `analysis filter` возвращают сводку по наборам.
Исходное число равно сумме исключённых и оставшихся замечаний.
Неоднозначные места входят в остаток. Если один источник отказал,
команда сообщает об ошибке и сохраняет результаты остальных источников.

## Пример

```json
{
  "failed": false,
  "output": "/project/reviewed",
  "reports": [{"set":"main","tool":"sarif","original":"check.sarif","version":null,"error":null}],
  "sets": {
    "main": {"original":1,"remaining":1,"excluded":0,"unresolved":1,"reasons":{},"audit":[]}
  }
}
```
