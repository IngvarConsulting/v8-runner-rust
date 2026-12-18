---
id: INV.USE-CASES.INSTALLED-EXTENSIONS-ARE-MATCHED-IN-ONE-PLACE
check:
  - tests/cli_apply.rs::apply_rejects_two_owners_of_an_installed_extension_before_any_write
  - tests/architecture_guardrails.rs::installed_extensions_are_matched_in_one_place
  - tests/cli_apply.rs::apply_uses_the_native_name_after_a_deferred_push_by_alias
  - tests/cli_apply.rs::apply_skips_an_uninstalled_empty_set_but_rejects_invalid_sources
  - tests/cli_make_download_all.rs::download_refuses_a_set_whose_sources_name_another_installed_extension
  - tests/cli_pull_all.rs::a_set_holding_an_extension_under_another_name_gets_no_second_set
---

# Наборы с составом базы сопоставляет одно место

`pull --all` и `download` без набора читают состав базы одним читателем
(`installed_extensions::read_installed_extensions`) и сопоставляют наборы проекта с ним одним
методом (`SourceSetInventory::installed_packages`): по имени расширения без учёта регистра.
Набор расширения, исходники которого называют другое установленное расширение, — отказ и `pull --all`, и
`download` до первой выгрузки.

Именованный `reset`, общий `apply` и проверка перед `push` сверяют имя из исходников через
`SourceSetInventory::has_installed_extension` без учёта регистра. `apply` применяет ту же
цель, что и `push`. Набор отсутствующего расширения без дескриптора при общем применении
пропускается. Ошибка чтения или неверный дескриптор останавливают команду до записи.
Если два набора или набор и расширение-инструмент адресуют одну и ту же цель записи,
команда отказывает до первой загрузки или применения.
