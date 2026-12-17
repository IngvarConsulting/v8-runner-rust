---
id: INV.USE-CASES.A-FULL-PULL-CAN-DEFER-GIT-REFRESH
check:
  - tests/architecture_guardrails.rs::a_full_pull_records_the_staged_tree_it_publishes
  - src/use_cases/source_changes.rs::an_edit_after_a_full_pull_was_published_stays_a_change
---

# Полный pull оставляет обновление индекса Git следующему обращению к Git

Проверка потерь перед заменой и восстановление после сбоя обязательны.
После публикации в память записывается подготовленный RawBlob без вызова Git.
Фильтры Git и преобразование окончаний строк не участвуют в вычислении хешей.
Подготовленные к коммиту данные не меняются.
