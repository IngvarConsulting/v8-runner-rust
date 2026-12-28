---
id: INV.USE-CASES.TEST-RUNS-ON-A-PREPARED-BASE
check:
  - tests/cli_infobase_cross_platform.rs::bsp_requires_a_prepared_base_and_never_replaces_sarif
  - tests/cli_test.rs::yaxunit_runs_on_a_prepared_file_base_without_memory
  - tests/cli_test.rs::vanessa_runs_on_a_prepared_file_base_without_memory
  - tests/cli_test.rs::test_rejects_missing_file_infobase_before_platform_launch
  - tests/cli_infobase_cross_platform.rs::test_skips_workspace_and_memory_but_keeps_the_file_base_lock
  - tests/cli_help.rs::test_rejects_removed_preparation_flags
---

# `test` запускает тесты на готовой ИБ

Проверка БСП, YAxUnit и Vanessa работают без загрузки исходников и без памяти обмена.
Команда `test bsp` принимает только файловые базы. Другие подключения отклоняются до запуска 1С.
Для файловой ИБ раннер проверяет наличие `1Cv8.1CD` до запуска клиента.
Если базу нужно обновить, вызывающая сторона выполняет `push` отдельно.
