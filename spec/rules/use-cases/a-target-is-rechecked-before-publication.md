---
id: INV.USE-CASES.A-TARGET-IS-RECHECKED-BEFORE-PUBLICATION
check:
  - src/use_cases/tools_download.rs::a_replaced_download_parent_preserves_foreign_stages_and_markers
  - src/use_cases/tools_download.rs::a_download_allows_new_parents_and_cleans_only_its_own_entries
  - tests/cli_tools_download.rs::tools_download_force_preserves_late_file
  - tests/cli_tools_download.rs::tools_download_force_preserves_late_directory
  - src/use_cases/tools_download.rs::a_replaced_yaml_is_not_overwritten
  - tests/cli_convert.rs::external_output_checks_and_reports_the_resolved_destination
  - tests/cli_convert.rs::convert_external_failures_leave_input_and_publication_target_intact
  - src/support/fs.rs::new_directory_publication_preserves_a_late_empty_target
  - src/use_cases/artifacts.rs::designer_export_rechecks_the_target_before_publishing
  - src/use_cases/dump_config.rs::finalize_edt_dump_revalidates_publish_target_after_import
  - src/use_cases/infobase_export.rs::publication_rejects_target_identity_change_after_provider_execution
  - src/use_cases/convert_sources/package.rs::a_package_target_is_rechecked_before_publication
  - tests/cli_convert.rs::convert_leaves_a_replaced_external_export_directory_alone
  - tests/cli_convert.rs::convert_rechecks_the_xml_destination_after_edt_export
  - tests/cli_convert.rs::convert_rechecks_the_edt_destination_after_xml_import
  - tests/architecture_guardrails.rs::every_staged_publication_rechecks_its_target_first
---

# Цель перепроверяется перед публикацией

Публикация через промежуточную копию у `make`, `convert` с пакетом, `pull`, `download`, `dist`, `tools download` при установке и
`infobase dump` после
работы исполнителя, перед заменой, перепроверяет цель: путь, который за это время стал
указывать в другое место, публикацию останавливает, и цель не трогается.

Для выгрузки внешнего файла EPF/ERF требуется новый каталог. Публикация сохраняет даже пустой каталог, появившийся после проверки цели. К этому моменту проверены XML-дескриптор, объявленные формы и макеты и сформирована опись файлов. Отмена до публикации оставляет цель свободной.

При преобразовании исходников XML → EDT и EDT → XML `convert` перед заменой каталога
повторно сверяет назначение пути с исходным. Если адрес изменился, команда называет
путь и оставляет обе цели нетронутыми. Согласие `--force` относится только к исходной цели.
