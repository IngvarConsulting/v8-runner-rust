---
id: INV.CLI.DIST-CREATES-A-DISTRIBUTION-FROM-THE-SELECTED-INFOBASE
check:
  - tests/cli_dist.rs::dist_does_not_replace_a_previous_distribution_through_an_output_link
  - tests/cli_dist.rs::dist_uses_the_selected_server_without_reading_sources
  - tests/cli_standalone_direct_gate.rs::dist_uses_the_direct_gate_to_create_the_distribution
  - tests/cli_dist.rs::dist_creates_one_package_with_each_previous_distribution_in_order
  - tests/cli_dist.rs::dist_rejects_invalid_output_and_from_before_starting_designer
  - tests/cli_dist.rs::dist_preserves_previous_output_on_refusal_or_missing_artifact
  - tests/cli_dist.rs::dist_preview_names_the_update_and_sources_without_creating_files
  - tests/cli_help.rs::dist_help_names_distribution_update_and_applied_configuration
---

# `dist` создаёт поставку или обновление из выбранной базы

Команда требует `--output`. Для `.cf` Конфигуратор получает `/CreateDistributionFiles -cffile`.
Для `.cfu` он получает `/CreateDistributionFiles -cfufile` и по одной паре `-f <поставка.cf>`
на каждый `--from` в порядке ввода. Все версии входят в одно обновление за один вызов.
Другой формат, `--from` у поставки и отсутствие `--from` у обновления отклоняются
до запуска Конфигуратора.

Путь `--output` не может указывать на одну из входных поставок `--from`.
Пользователь заранее применяет конфигурацию к БД. Если требуется применение,
платформа отказывает. Команда передаёт причину и не меняет базу.
Превью не запускает платформу. Для замены прежнего файла нужны успешный вызов,
новый непустой файл и [повторная проверка цели](../use-cases/a-target-is-rechecked-before-publication.md).
