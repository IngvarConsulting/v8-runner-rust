---
id: INV.USE-CASES.PUSH-UPDATES-ONLY-INSTALLED-EXTENSIONS
check:
  - tests/cli_push_extensions.rs::changing_the_descriptor_during_import_cannot_redirect_apply_or_generation
  - tests/cli_push_extensions.rs::a_push_refuses_an_absent_xml_name_without_creating_or_touching_another_extension
  - tests/cli_push_extensions.rs::a_push_uses_the_xml_name_for_import_apply_and_generation_but_keeps_the_set_alias
  - tests/cli_push_extensions.rs::a_push_without_a_generation_answer_reports_work_and_keeps_no_generation_confirmation
  - tests/cli_extensions.rs::extensions_create_uses_the_descriptor_instead_of_the_set_alias
  - tests/cli_extensions.rs::extensions_set_changes_only_the_requested_installed_properties
---

# `push` обновляет только установленные расширения

Набор выбирает исходники. Команда `extensions create --source-set sales` создаёт расширение
по `Name`, `NamePrefix` и `ConfigurationExtensionPurpose` из `Configuration.xml`.
Для создания по исходникам и отправки с проверкой поколения в файловую базу
раннер [предпочитает доступный `ibcmd`](the-agent-leads-a-default-chain.md).
До первой записи `push` проверяет присутствие расширений по имени из исходников даже с
`--force`. Если расширения нет, раннер подсказывает команду создания. UUID у разных
экземпляров может совпадать. Переименование выполняют в Конфигураторе.

После применения раннер запрашивает поколение по имени расширения. Если ответ получить
не удалось, раннер сообщает о записи в базу и не подтверждает поколение в памяти обмена.
