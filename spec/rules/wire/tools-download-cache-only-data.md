---
id: CTR.WIRE.TOOLS-DOWNLOAD-CACHE-ONLY-DATA
version: 3
artifact: docs/schemas/command-data/tools-download-cache-only.schema.json
check:
  - tests/cli_tools_download.rs::tools_download_offline_checks_the_exact_pin_without_any_network_requests
  - tests/cli_tools_download.rs::tools_download_offline_requires_cache_only_tag_and_sha_before_network
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_tools_download.rs::tools_download_cache_only_verifies_and_reuses_pinned_yaxunit_without_project
  - tests/cli_tools_download.rs::tools_download_cache_only_verifies_vanessa_zip_before_extracting_and_reuses_its_epf
  - tests/cli_tools_download.rs::tools_download_cache_only_rejects_missing_or_invalid_pin_before_creating_cache
  - tests/cli_tools_download.rs::tools_download_cache_only_refuses_a_dangling_native_lock_symlink_before_network
  - tests/cli_tools_download.rs::tools_download_cache_only_reports_proven_failure_reasons
---

# `data` команды `tools download --cache-only`

Команда выбирает точный опубликованный тег в репозитории инструмента. В успешном конверте
`command` равна `tools download`, `data.mode` равна `cache-only`, `data.tool` принимает
`vanessa`, `yaxunit` или `client-mcp`, а `tag` повторяет запрошенный тег. `asset` содержит GitHub `id`,
исходное `name` и проверенный `sha256` опубликованного файла. `artifact` содержит абсолютный
`path` и `sha256` готового файла. Для Vanessa первый хеш относится к ZIP, второй к EPF.
`reused` означает, что существующая запись повторно проверена и взята из кэша.

С `--offline` успех всегда означает `reused: true`. Отсутствие записи не устанавливает `download_reason`.

## Отказы

У распознанного отказа сохраняются `error.code: runtime_failure`, `error.kind: runtime`
и код выхода 3. `error.download_reason` может принимать одно из четырёх значений.

| Причина | Подтверждение |
| --- | --- |
| `release_not_found` | Ответ HTTP 404 на запрос точного тега от настроенного API релизов без смены URL. По умолчанию используется официальный GitHub API. |
| `asset_not_found` | В опубликованном релизе запрошенного тега нет ни одного ассета с точным ожидаемым именем. |
| `download_unavailable` | Сбой HTTP-запроса или чтения, тайм-аут либо HTTP-отказ. Сюда входят 404 после смены URL релиза и 404 при скачивании уже выбранного ассета. |
| `checksum_mismatch` | SHA-256 байтов скачанного либо повторно проверенного ассета расходится с закреплённым SHA-256. |

При некорректных метаданных, чужом теге, черновике, повторяющемся имени ассета,
ошибке кэша или отмене поле опускается. Причину определяют по ответу HTTP,
проверенным метаданным или сравнению хешей. Текст ошибки в решении не участвует.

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
