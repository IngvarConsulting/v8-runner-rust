---
id: CTR.WIRE.INFOBASE-SNAPSHOT-DATA
version: 1
artifact: docs/schemas/command-data/infobase-snapshot.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::every_previewable_command_answers_in_the_form_declared_for_it
  - tests/cli_file_snapshot.rs::one_snapshot_seeds_independent_new_bases
---

# Ответ команды `infobase snapshot`

В `data.output` указан каталог снимка. При `dry_run: true` поле `image`
равно `null`. После публикации `image` содержит размер файла в байтах
(`size`) и контрольную сумму (`sha256`) из `snapshot.json`.

## Пример

```json
{
  "output": "sample",
  "dry_run": true,
  "image": null
}
```
