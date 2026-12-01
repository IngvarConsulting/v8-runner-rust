---
id: INV.CLI.CONVERT-TAKES-A-SET-OR-A-PACKAGE-FILE
check:
  - tests/cli_convert.rs::cleaning_before_external_export_preserves_an_input_in_the_platform_logs
  - tests/cli_convert.rs::convert_external_bare_name_prefers_the_configured_set_and_a_path_selects_the_file
  - src/use_cases/request.rs::convert_distinguishes_package_files_external_files_and_explicit_set_names
  - src/cli/args.rs::parses_convert_with_source_set
  - tests/cli_help.rs::convert_help_uses_output_target_root_name
  - tests/cli_convert.rs::convert_a_package_file_to_xml_exports_it_in_a_throwaway_base
---

# Позиционный аргумент `convert` — набор или файл пакета

Аргумент с расширением `.cf` или `.cfe`, в любом регистре, считается файлом пакета.
Для `.epf` и `.erf` (также в любом регистре) точное совпадение аргумента с
именем объявленного набора выбирает набор, а любое другое написание выбирает файл.
Например, при наборе `Report.erf` путь `./Report.erf` выбирает одноимённый файл.
Это решение владельца по #835 сохраняет смысл прежних вызовов наборов.
Остальные значения считаются именами наборов. Скрытый ключ `--source-set <имя>` — прежнее
написание позиционного набора: справка его не показывает, и он называет набор при любом
имени, даже оканчивающемся на `.cf`.
