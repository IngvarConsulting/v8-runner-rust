---
id: INV.CLI.PREVIEW-DISPATCHES-NOTHING
check:
  - tests/cli_dist.rs::dist_preview_names_the_update_and_sources_without_creating_files
  - tests/cli_build.rs::build_dry_run_plans_every_source_set_without_dispatching_designer
  - tests/cli_artifacts.rs::artifacts_dry_run_plans_the_package_without_building_it
  - tests/cli_convert.rs::convert_dry_run_plans_every_source_set_without_dispatching_the_edt_cli
  - tests/cli_convert.rs::convert_a_package_preview_dispatches_nothing
  - tests/contract_previews.rs::no_preview_creates_anything_in_the_work_path
  - tests/contract_previews.rs::no_preview_claims_that_an_executor_got_work
  - src/use_cases/convert_sources.rs::an_interrupted_preview_reports_no_work_for_the_edt_cli
  - tests/cli_build.rs::a_planned_edt_build_does_not_load_the_generated_designer_files
  - tests/cli_pull_memory.rs::a_preview_names_the_mode_the_pull_would_run
  - tests/cli_pull_all.rs::a_pull_all_preview_reads_nothing_and_writes_nothing
  - tests/cli_make_download_all.rs::make_without_a_set_preview_builds_nothing
  - tests/cli_make_download_all.rs::download_without_a_set_preview_reads_nothing
  - tests/cli_init.rs::a_cluster_preview_names_the_target_without_dispatching_the_designer
  - tests/cli_init.rs::an_existing_cluster_base_refuses_in_preview_and_before_creation
---

# Превью не запускает исполнителя

В режиме превью ни одна команда не доходит до запуска процесса платформы и не создаёт
целей.

Исключение одно: превью, чей отказ зависит от регистрации базы в кластере, читает её через
`rac` у RAS, выбранного по правилу [временного RAS](../platform/command-ras-lifetime.md),
вплоть до временного `ras` этой команды. Исполнителя работы — Конфигуратор,
`ibcmd`, агент — такое превью не запускает, целей и файлов состояния не создаёт.

Там, где выбора исполнителя нет, превью говорит об этом закрытым признаком
`provider_dispatched: false` и предметом самого глагола — набором, артефактом, режимом,
целевым путём. Словарь кандидатов с единственным элементом и зеркальные коллекции
«запланировано» против «сделано» не заводятся: поля называют то, что было бы сделано, а
получил ли исполнитель работу, говорит признак.

Предел знания превью называет отдельным значением поля — `status: planned`,
`exit_code: -1`, — а не умолчанием соседнего.
