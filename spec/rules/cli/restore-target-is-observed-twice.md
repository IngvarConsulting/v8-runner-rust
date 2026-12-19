---
id: INV.CLI.RESTORE-TARGET-IS-OBSERVED-TWICE
check:
  - src/use_cases/infobase_export.rs::restore_rechecks_file_presence_after_preparation
  - tests/cli_infobase_cross_platform.rs::restore_refuses_server_creation_before_dispatch
  - tests/cli_infobase_cross_platform.rs::restore_does_not_report_an_unobservable_file_target_as_present_or_absent
  - tests/cli_infobase.rs::restore_create_over_an_existing_infobase_is_refused_as_a_validation_error
  - tests/cli_infobase.rs::restore_replace_of_an_absent_infobase_is_refused_as_a_validation_error
  - tests/cli_infobase.rs::restore_creates_an_absent_infobase_through_designer
  - tests/cli_infobase.rs::restore_replaces_an_existing_infobase_through_designer
  - tests/cli_infobase_cross_platform.rs::designer_dt_restore_authenticates_only_existing_targets
---

# Наличие цели проверяется до выбора исполнителя и повторно под блокировкой

Файловая цель опознаётся по файлу базы данных; проверка идёт до выбора исполнителя и повторяется под блокировкой, потому что между ними цель могла измениться.

На обоих этапах конфликт режима даёт `invalid_argument` с прежним сообщением.
Для `--create` при наличии файловой ИБ в ответе есть `error.target_present: true`,
для `--replace` при её отсутствии — `error.target_present: false`. Если наличие
файла определить нельзя, команда отказывает без этого поля. Режим не меняется.

Для кластера и автономного сервера разрешён только явный `--replace`. Режим
`--create` отклоняется до выбора исполнителя с кодом `invalid_argument`.
Наличие серверной ИБ раннер не определяет и в ответ не включает.

Для отсутствующей файловой цели Designer запускает `/RestoreIB` без отдельных полей
`user` и `password`: пользователи появятся после загрузки DT. При замещении существующей
файловой или серверной ИБ эти поля передаются как обычно. То же правило действует для
Designer при загрузке DT в новую файловую копию через `infobase create --from`.
