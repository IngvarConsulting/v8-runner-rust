---
id: INV.CLI.MAKE-SELECTS-NO-INFOBASE
check:
  - tests/cli_infobase_cross_platform.rs::make_previews_an_external_set_in_the_selected_infobase
  - src/cli/args.rs::make_use_infobase_conflicts_with_build_base_options
  - tests/cli_make_download_all.rs::make_needs_no_infobase_and_refuses_the_infobase_key
  - tests/cli_global_flags.rs::a_leaf_that_selects_no_base_refuses_the_base_key
  - tests/cli_agent_standalone.rs::extensions_go_through_the_gate_and_make_never_does
---

# По умолчанию `make` базу проекта не выбирает

Без `--use-infobase` команда `make` собирает пакет в базе сборки раннера и базу проекта не выбирает: проект без
местного слоя и без `origin` собирает пакет, а `--infobase` у `make` — отказ валидации.
В этом режиме команда не открывает шлюз автономного сервера.

`make <SET> --use-infobase` выбирает базу проекта по общим правилам, включая
`--infobase`. Допустим один набор EPF или ERF без `--full` и `--extension`.
