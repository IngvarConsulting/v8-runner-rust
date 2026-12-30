---
id: INV.USE-CASES.QUALITY-RUN-REQUIRES-EPF-SUCCESS
check:
  - tests/cli_quality_run.rs::epf_requires_a_result_contract_before_execution
  - tests/cli_quality_run.rs::a_zero_client_exit_needs_explicit_epf_success_before_copy
  - src/use_cases/quality/execution/epf.rs::only_a_fresh_exact_epf_success_marker_is_accepted
---

# Подтверждение результата EPF

В `quality run` для шага `runner launch --execute` обязателен `epf_result`.
Успех требует нулевого кода клиента и нового обычного файла в каталоге
прогона с заданной строкой успеха. Файл, существовавший до запуска,
или ссылка не подтверждает успех. При ошибке зависимый шаг с условием
`success` остаётся заблокированным, даже если клиент завершился штатно.
