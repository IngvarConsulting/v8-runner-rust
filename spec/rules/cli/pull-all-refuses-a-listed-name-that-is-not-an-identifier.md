---
id: INV.CLI.PULL-ALL-REFUSES-A-LISTED-NAME-THAT-IS-NOT-AN-IDENTIFIER
check:
  - tests/cli_infobase_cross_platform.rs::bulk_exports_keep_simple_and_dotted_extension_names
  - src/platform/extension_inventory.rs::the_designer_name_list_is_read_line_by_line_and_fail_closed
  - tests/cli_pull_all.rs::a_listed_name_that_is_not_an_identifier_is_refused_before_any_dump
  - tests/cli_dump_agent.rs::pull_all_through_the_agent_refuses_a_name_that_is_not_an_identifier
---

# Массовая выгрузка проверяет каждую часть имени расширения

В списке расширений базы `pull --all` и `download` без набора принимают один
идентификатор 1С или несколько идентификаторов через точку, например `Демо.Документ`.
Обе команды передают имя целиком. Если хотя бы одна часть пуста или содержит
недопустимый символ, команда отказывает до первой выгрузки у любого исполнителя.
`pull --all` при этом оставляет проектный файл без изменений.
