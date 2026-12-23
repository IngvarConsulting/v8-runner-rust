---
id: CTR.WIRE.CACHE-CLEAN-DATA
version: 1
artifact: docs/schemas/command-data/cache-clean.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_cache.rs::preview_and_apply_do_not_depend_on_project_or_base_inventory
  - tests/cli_cache.rs::removed_selection_flag_is_rejected_before_cleanup
  - tests/cli_cache.rs::locked_file_does_not_hide_the_rest_of_the_result
  - tests/cli_cache.rs::never_traverses_profile_or_cache_junctions
  - tests/cli_cache.rs::rejects_redirected_ancestors_and_counts_shared_roots_once
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
---

# Явная очистка кешей 1С

`cache clean` показывает кеши всех баз текущего пользователя Windows,
в том числе из других рабочих копий. Только `--apply` разрешает удаление.
Команда не проверяет базы и сеансы, не требует проекта и не запускает
платформу. Раннер сохраняет файлы `.pfl` и не следует по ссылкам.

В превью `dry_run` истинен, `directories[].bytes` показывает размер
кандидатов, `removed` ложен. При выполнении `bytes` учитывает только
удалённые файлы. `removed` истинен, если удалён сам каталог.
Ошибка отдельного файла попадает в `errors` с путём и причиной.
Обработка остальных файлов продолжается. При частичном отказе сохраняется
`data`, а команда завершается с ненулевым кодом.

## Пример

Пример частичного результата при занятом файле в первом каталоге.

```json
{
  "dry_run": false,
  "directories": [
    {"path": "<профиль>/<A>/Config", "bytes": 0, "removed": false},
    {"path": "<профиль>/<B>/SICache", "bytes": 512, "removed": true}
  ],
  "errors": [{"path": "<профиль>/<A>/Config/file", "reason": "<причина>"}],
  "duration_ms": 8
}
```
