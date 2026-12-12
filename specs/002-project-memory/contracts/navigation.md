# Приёмка маршрутов

- US1. Сопоставить все файлы arc42 до и после переноса с поправкой на адреса.
  Выполнить `every_top_level_module_is_a_block_of_the_module_map` и
  `every_link_on_the_agent_route_resolves` из `tests/architecture_guardrails.rs`.
- US1 и US2. Проверить `every_rule_lives_in_the_registry`,
  `old_adr_numbers_address_nothing` и `every_mentioned_rule_name_exists`
  из `tests/arch_rules.rs`. Сохранить обход прежних источников.
- US2. В чистой копии пройти [сценарий](../quickstart.md). При ревью проверить,
  что корневые инструкции сохранили силу, а полная карта процесса одна.
