---
id: INV.USE-CASES.VANESSA-SMOKE-GENERATION
check:
  - src/use_cases/run_tests/generate.rs::smoke_table_resets_unselected_defaults
  - src/use_cases/run_tests/generate.rs::smoke_rules_are_independent_and_order_is_stable
---

# Профиль определяет состав дымовых сценариев Vanessa

При одинаковых метаданных, данных и профиле порядок файлов и сценариев
воспроизводим. Генератор явно задаёт выбранные и отключённые действия.

Каждое исключение получает список совпадений или попадает в список правил
без совпадений. Действия с группами можно исключать отдельно. Несколько
совпадений меняют один сценарий один раз. В режиме `exclude` он отсутствует
в файле, в режиме `skipped` выполняется шаг остановки со статусом `Skipped`.
