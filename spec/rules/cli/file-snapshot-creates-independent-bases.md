---
id: INV.CLI.FILE-SNAPSHOT-CREATES-INDEPENDENT-BASES
check:
  - tests/cli_file_snapshot.rs::truncated_image_is_rejected_even_during_preview
  - tests/cli_file_snapshot.rs::snapshot_creation_respects_unfinished_recreation
  - tests/cli_file_snapshot.rs::one_snapshot_seeds_independent_new_bases
  - tests/cli_file_snapshot.rs::an_open_database_prevents_capture
  - src/use_cases/init_project/snapshot.rs::cancellation_discards_only_the_current_stage
---

# Снимок даёт независимые копии закрытой файловой базы

`infobase snapshot --output` читает файл базы при исключительном доступе.
Занятый источник остаётся без изменений. `infobase create --from-snapshot`
публикует новую базу только после сверки размера и SHA-256 отдельной копии.
До копирования, в том числе в превью, раннер сверяет размер файла с описанием
и отказывает при остатке прежнего пересоздания целевой базы.
Обе команды сохраняют существующие цели. При отмене удаляются только
временные данные текущей операции.
