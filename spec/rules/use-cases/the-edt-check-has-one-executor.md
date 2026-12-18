---
id: INV.USE-CASES.THE-EDT-CHECK-HAS-ONE-EXECUTOR
check:
  - tests/architecture_guardrails.rs::the_edt_project_check_has_one_executor
  - tests/architecture_guardrails.rs::the_edt_check_finder_sees_a_second_executor_under_another_name
---

# Проверку проекта EDT выполняет единственный исполнитель

Проверку `check` для проекта формата EDT выполняет сценарий `use_cases::check_syntax`.
Только он запускает `validate` EDT и читает её журнал. В интерактивном режиме
команда держит общую сессию до окончания проверки проектов.
