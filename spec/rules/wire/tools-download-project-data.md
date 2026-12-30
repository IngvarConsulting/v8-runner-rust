---
id: CTR.WIRE.TOOLS-DOWNLOAD-PROJECT-DATA
version: 1
artifact: docs/schemas/command-data/tools-download-project.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_tools_download.rs::project_restores_verified_releases_without_network
  - tests/cli_tools_download.rs::project_reuses_a_release_after_pinning_its_digest
  - tests/cli_tools_download.rs::project_checks_local_version_pin_and_rejects_unsafe_names
  - tests/cli_tools_download.rs::project_rejects_a_wrong_published_checksum
  - tests/cli_tools_download.rs::project_shares_a_release_but_not_working_files
  - tests/cli_tools_download.rs::project_updates_only_the_unchanged_owned_file_offline
  - tests/cli_tools_download.rs::project_detects_in_place_edits_during_download
  - tests/cli_tools_download.rs::project_publishes_in_order_and_resumes_after_a_bad_third_pin
  - tests/cli_tools_download.rs::project_does_not_fetch_repeated_dependencies_twice
---

# `data` команды `tools download project`

Для каждой зависимости в порядке объявления раннер сообщает инструмент,
тег, источник и путь с SHA-256 установленного файла. Для релиза и кеша
`asset` описывает исходный файл выпуска. Для локального файла тег задаёт
проект, раннер сверяет байты с обязательным SHA-256. В режиме `--offline`
запросов к сети нет. Ошибка отсутствия записи называет инструмент и тег.

Если после установки по тегу проект закрепил сумму исходного файла,
команда возвращает `source: cache` и для проверенной записи по тегу
с той же суммой. Для Vanessa сравнивается сумма архива.

Абсолютный `tools.cache_root` меняет только корень `tools/pinned-v1`.
Каждый проект получает независимую копию. Обычные файлы из кеша читаются
блоками. До публикации проверяется весь файл. Для Vanessa проверяются
ZIP и соответствие EPF. Ошибка и отмена сохраняют предыдущие установки.

Только `--update` разрешает заменить отличающийся файл того же инструмента.
Метка должна подтверждать имя, идентификатор и SHA-256 прежнего файла.
При сбое замены остаётся доступна прежняя копия. Автономная проверка
выбранной зависимости не создаёт файлы и не запускает установку.

Раннер готовит параллельно до четырёх разных релизов. Рабочие копии
публикуются строго в порядке списка. Первая ошибка по порядку списка
останавливает публикацию. При ошибке и отмене полностью проверенные
записи сохраняются в кеше, в том числе для последующих зависимостей.

## Пример

```json
{
  "tools": [{
    "tool": "yaxunit",
    "tag": "25.12",
    "source": "local-pin",
    "artifact": {
      "path": "/work/tools/tests.cfe",
      "sha256": "805a2277c997a3c24be0b0d080696479e91e4a15ed7e27aaf3991a7346522d70"
    }
  }]
}
```
