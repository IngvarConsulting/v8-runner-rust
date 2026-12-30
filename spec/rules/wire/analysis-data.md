---
id: CTR.WIRE.ANALYSIS-DATA
version: 2
artifact: docs/schemas/command-data/analysis.schema.json
check:
  - tests/cli_analysis.rs::project_audit_keeps_only_unambiguous_logical_objects
  - tests/cli_analysis.rs::strict_input_failure_targets_requested_set_and_preserves_independent_runs
  - tests/cli_analysis.rs::support_does_not_hide_a_module_linked_outside_the_set
  - tests/cli_analysis.rs::late_error_restores_audit_and_allows_the_next_report
  - tests/cli_analysis.rs::conflicting_check_result_scope_prevents_both_exclusions
  - tests/cli_analysis.rs::explicit_input_does_not_assign_unscoped_check_findings_to_a_project_rule
  - tests/cli_analysis.rs::project_exclusions_match_exactly_and_replay_originals
  - tests/cli_analysis.rs::invalid_project_exclusions_fail_before_output
  - tests/cli_analysis.rs::analysis_filters_only_unambiguous_modules_in_the_selected_set
  - tests/cli_analysis.rs::analysis_retains_success_when_another_input_fails
  - tests/cli_analysis.rs::check_report_routes_each_run_without_losing_unassigned_findings
  - tests/cli_analysis.rs::check_uris_start_at_the_project_and_stay_in_the_reported_set
  - src/command_data.rs::generated_command_data_schemas_are_current
---
# Отчёты анализа

`analysis run` и `analysis filter` возвращают сводку по наборам.
Исходное число равно сумме исключённых и оставшихся замечаний.
Сумма project_excluded и support_excluded равна excluded.
Сначала применяются точные исключения проекта по анализатору, коду, тексту
и набору. Для них аудит указывает id и обоснование. Если известно одно полное
логическое имя объекта, аудит сохраняет его в `logical_object`. Разные имена
или отсутствие имени оставляют поле незаполненным и не меняют решение фильтра.
Для точечного исключения список физических модулей пуст. Неоднозначная связь
со строкой кода не даёт основания для исключения. При несовпадении набора
замечания с набором входа оба фильтра сохраняют запись. Если один источник отказал,
команда сообщает об ошибке и сохраняет результаты остальных источников.

При `--input FILE` фильтр выбирает набор отдельно для каждого запуска SARIF
по `properties.v8SourceSet`. У `check` относительный URI начинается от корня
проекта. Замечания без набора в таком отчёте остаются в нём и входят в
`sets[""].unresolved` даже при явном указании набора во входе.
При `--input SET=FILE` другой набор в отчёте означает ошибку.

У `check` противоречивый или неизвестный `properties.source_set` замечания
также запрещает исключение. При ошибке разбора входного файла откатываются
все его запуски, счётчики и аудит. Поле `error_targets` связывает ошибку с планом
по известным анализаторам и наборам. При отклонении `SET=FILE` ошибка
относится к запрошенному набору. При несовпадении `error` называет оба набора.
Путь через ссылку за пределы набора не даёт основания для исключения по поддержке.
У принятых запусков `run` и
`filtered_run` связывают исходный и итоговый SARIF со счётчиками и аудитом.
Явный сбой выполнения сохраняется даже при нулевом остатке.

## Пример

```json
{
  "failed": false,
  "output": "/project/reviewed",
  "reports": [{
    "set":"main","tool":"sarif","original":"check.sarif","version":null,
    "error":null,"error_targets":[],
    "runs":[{"run":0,"filtered_run":0,"analyzer":"v8-runner check","source_set":"main","execution_successful":true,"original":1,"project_excluded":0,"support_excluded":0,"remaining":1,"unresolved":1}]
  }],
  "sets": {
    "main": {"original":1,"remaining":1,"excluded":0,"project_excluded":0,"support_excluded":0,"unresolved":1,"reasons":{},"audit":[]}
  }
}
```
