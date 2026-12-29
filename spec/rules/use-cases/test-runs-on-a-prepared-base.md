---
id: INV.USE-CASES.TEST-RUNS-ON-A-PREPARED-BASE
check:
  - tests/cli_test.rs::yaxunit_runs_on_a_prepared_file_base_without_memory
  - tests/cli_test.rs::vanessa_runs_on_a_prepared_file_base_without_memory
  - tests/cli_test.rs::test_rejects_missing_file_infobase_before_platform_launch
  - tests/cli_infobase_cross_platform.rs::test_skips_workspace_and_memory_but_keeps_the_file_base_lock
  - tests/cli_help.rs::test_rejects_removed_preparation_flags
  - src/use_cases/vanessa/manager.rs::va_manager_keeps_compatible_launch_keys
  - src/use_cases/vanessa/manager.rs::va_manager_names_invalid_fields_without_echoing_values
  - src/use_cases/run_tests.rs::va_manager_rejects_incomplete_credentials_without_echoing_them
  - src/use_cases/run_tests.rs::va_manager_requires_a_distinct_prepared_database
---

# `test` запускает тесты на готовой ИБ

YAxUnit и Vanessa работают без загрузки исходников и без памяти обмена.
Для файловой ИБ раннер проверяет наличие `1Cv8.1CD` до запуска клиента.
Если базу нужно обновить, вызывающая сторона выполняет `push` отдельно.

При заданном manager_infobase менеджер и файловый клиент используют разные готовые файлы 1Cv8.1CD. Выбранная ИБ задаёт активного клиента. Совпадение имени или синонима v8-runner в шаблоне запрещено.
