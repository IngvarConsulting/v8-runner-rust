---
id: INV.USE-CASES.A-RUNNER-DIRECTORY-IS-NOT-QUESTIONED
check:
  - src/use_cases/dump_config.rs::dump_full_edt_ibcmd_exports_to_designer_mirror_before_edt_import
  - tests/cli_convert.rs::convert_without_source_set_processes_all_source_sets_into_work_path_out
---

# Служебным каталогам не требуется подтверждение замены

Служебный снимок Конфигуратора у проекта EDT и вывод `convert` по умолчанию
под `workPath` обновляются без `--force`.
