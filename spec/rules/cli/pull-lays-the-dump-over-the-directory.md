---
id: INV.CLI.PULL-LAYS-THE-DUMP-OVER-THE-DIRECTORY
check:
  - tests/cli_dump.rs::a_pull_over_a_nested_directory_runs_without_version_control
  - tests/cli_dump.rs::a_pull_into_an_empty_directory_runs_without_version_control
  - tests/cli_pull_memory.rs::a_full_dump_over_the_directory_overwrites_only_exported_files
  - tests/cli_dump.rs::an_incremental_pull_overwrites_the_edited_destination
  - tests/cli_dump.rs::a_partial_pull_preserves_unrelated_edits
  - tests/cli_dump.rs::a_pull_lays_the_dump_over_the_directory_and_force_brings_it_to_the_base
  - tests/cli_dump.rs::an_edt_pull_replaces_the_entire_project
---

# Выгрузка ложится поверх каталога пообъектно

`pull` кладёт выгруженное поверх каталога так, как платформа отдаёт изменившееся; чего в
базе нет, остаётся на месте. Слияния версий раннер не делает: историю, трёхстороннее
слияние и разметку конфликтов держит система контроля версий.

`pull --force` приводит каталог ровно к базе, и лишнее исчезает. Для формата EDT слияния
нет ни в одном режиме. Любая выгрузка заменяет проект целиком.
Пользователь сохраняет местные правки заранее. Фактический режим
ответ называет по `INV.USE-CASES.THE-DUMP-MODE-IS-FORECAST-IN-THE-SAME-COMMAND`.
