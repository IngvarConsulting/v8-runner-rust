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
