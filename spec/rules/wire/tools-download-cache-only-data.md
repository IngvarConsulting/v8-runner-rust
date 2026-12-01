---
id: CTR.WIRE.TOOLS-DOWNLOAD-CACHE-ONLY-DATA
version: 1
artifact: docs/schemas/command-data/tools-download-cache-only.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_tools_download.rs::tools_download_cache_only_verifies_and_reuses_pinned_yaxunit_without_project
  - tests/cli_tools_download.rs::tools_download_cache_only_verifies_vanessa_zip_before_extracting_and_reuses_its_epf
  - tests/cli_tools_download.rs::tools_download_cache_only_rejects_missing_or_invalid_pin_before_creating_cache
  - tests/cli_tools_download.rs::tools_download_cache_only_refuses_a_dangling_native_lock_symlink_before_network
---

# `data` команды `tools download --cache-only`

Команда выбирает точный опубликованный тег в репозитории инструмента. В успешном конверте
`command` равна `tools download`, `data.mode` равна `cache-only`, `data.tool` принимает
`vanessa` или `yaxunit`, а `tag` повторяет запрошенный тег. `asset` содержит GitHub `id`,
исходное `name` и проверенный `sha256` опубликованного файла. `artifact` содержит абсолютный
`path` и `sha256` готового файла. Для Vanessa первый хеш относится к ZIP, второй к EPF.
`reused` означает, что существующая запись повторно проверена и взята из кэша.

## Пример

```json
{
  "mode": "cache-only",
  "tool": "yaxunit",
  "tag": "25.12",
  "asset": {
    "id": 334915768,
    "name": "YAxUnit-25.12.cfe",
    "sha256": "805a2277c997a3c24be0b0d080696479e91e4a15ed7e27aaf3991a7346522d70"
  },
  "artifact": {
    "path": "C:\\cache\\runner\\tools\\pinned-v1\\c221438c78d1a90f270c73a24cf9b2a485b206733f9d0f368997dfd301fa8ed8\\YAxUnit.cfe",
    "sha256": "805a2277c997a3c24be0b0d080696479e91e4a15ed7e27aaf3991a7346522d70"
  },
  "reused": true
}
```
