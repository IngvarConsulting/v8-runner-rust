---
id: INV.CLI.STATUS-NAMES-AN-EXTENSION-WITHOUT-A-PROJECT
check:
  - tests/cli_status.rs::status_names_an_extension_without_a_project
  - tests/cli_status.rs::status_matches_extension_names_without_case
  - tests/cli_live_agent_portable.rs::status_checks_the_loaded_extension_by_its_metadata_name
  - tests/cli_status.rs::status_marks_the_client_mcp_tool_extension
---

# `status` называет расширение базы без набора в проекте

`status` читает состав расширений базы и сопоставляет его с наборами расширений
проекта по имени, которым набор называет расширение платформе, без учёта регистра — и у
латиницы, и у кириллицы. Расширение базы без набора отвечает `source_set: null`, набор
проекта без расширения в базе стоит в `missing_in_base`. Расширение-инструмент клиентского
MCP (`tools.client_mcp.extension`) набором не объявляется
(`INV.CLI.PULL-ALL-DOES-NOT-DECLARE-THE-CLIENT-MCP-TOOL-EXTENSION`) и отвечает `tool: true`:
за расширение без проекта оно не выдаётся.

При [проверке загруженного поколения через `ibcmd`](status-predicts-the-push-generation-check.md)
в DESIGNER имя в ИБ берётся из `Configuration.xml`. В `source_set` и `missing_in_base`
остаются имена наборов проекта.

Источник: [`cli.html`](../../../docs/site/cli.html), раздел «У расширения в базе без проекта
есть имя».
