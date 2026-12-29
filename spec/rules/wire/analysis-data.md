---
id: CTR.WIRE.ANALYSIS-DATA
version: 2
artifact: docs/schemas/command-data/analysis.schema.json
check:
  - tests/cli_analysis.rs::project_exclusions_match_exactly_and_replay_originals
  - tests/cli_analysis.rs::invalid_project_exclusions_fail_before_output
  - tests/cli_analysis.rs::analysis_filters_only_unambiguous_modules_in_the_selected_set
  - tests/cli_analysis.rs::analysis_retains_success_when_another_input_fails
  - src/command_data.rs::generated_command_data_schemas_are_current
---
# Отчёты анализа

`analysis run` и `analysis filter` возвращают сводку по наборам.
Исходное число равно сумме исключённых и оставшихся замечаний.
Сумма project_excluded и support_excluded равна excluded.
Сначала применяются точные исключения проекта по анализатору, коду, тексту
и набору. Для них аудит указывает id и обоснование. Неоднозначная связь
со строкой кода не даёт основания для исключения. При несовпадении набора
замечания с набором входа оба фильтра сохраняют запись. Если один источник отказал,
команда сообщает об ошибке и сохраняет результаты остальных источников.

## Пример

```json
{
  "failed": false,
  "output": "/project/reviewed",
  "reports": [{"set":"main","tool":"sarif","original":"check.sarif","version":null,"error":null}],
  "sets": {
    "main": {"original":1,"remaining":1,"excluded":0,"project_excluded":0,"support_excluded":0,"unresolved":1,"reasons":{},"audit":[]}
  }
}
```
