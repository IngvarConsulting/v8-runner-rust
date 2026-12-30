---
id: INV.USE-CASES.PUSH-UPDATES-ONLY-INSTALLED-EXTENSIONS
check:
  - tests/cli_push_extensions.rs::install_skips_unchanged_sources_unless_full_is_requested
  - tests/cli_push_extensions.rs::install_plans_then_creates_only_missing_dependencies_before_import
  - tests/cli_push_extensions.rs::changing_the_descriptor_during_import_cannot_redirect_apply_or_generation
  - tests/cli_push_extensions.rs::a_push_refuses_an_absent_xml_name_without_creating_or_touching_another_extension
  - tests/cli_push_extensions.rs::a_push_uses_the_xml_name_for_import_apply_and_generation_but_keeps_the_set_alias
  - tests/cli_push_extensions.rs::a_push_without_a_generation_answer_reports_work_and_keeps_no_generation_confirmation
  - tests/cli_extensions.rs::extensions_create_uses_the_descriptor_instead_of_the_set_alias
  - tests/cli_extensions.rs::extensions_set_changes_only_the_requested_installed_properties
---

# Обычный `push` обновляет только установленные расширения

Набор выбирает исходники. Команда `extensions create --source-set sales` создаёт расширение
по `Name`, `NamePrefix` и `ConfigurationExtensionPurpose` из `Configuration.xml`.
Для создания по исходникам и отправки с проверкой поколения в файловую базу
раннер [предпочитает доступный `ibcmd`](the-agent-leads-a-default-chain.md).
До первой записи `push` проверяет присутствие расширений по имени из исходников даже с
`--force`. Если расширения нет, раннер подсказывает команду создания. UUID у разных
экземпляров может совпадать. Переименование выполняют в Конфигураторе.

Исключение — `push <SET> --install` для файловой базы DESIGNER через `ibcmd`.
Раннер обрабатывает выбранный набор и его зависимости по изменениям.
Полную загрузку задают `--full` или `--force`. Раннер проверяет состав базы
перед загрузкой расширений и создаёт отсутствующие расширения перед их импортом
только с явным `--force`. Предпросмотр показывает условное создание без запуска
платформы. Обычные проверки поколения сохраняются.

После применения раннер запрашивает поколение по имени расширения. Если ответ получить
не удалось, раннер сообщает о записи в базу и не подтверждает поколение в памяти обмена.
