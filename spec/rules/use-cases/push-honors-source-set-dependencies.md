---
id: INV.USE-CASES.PUSH-HONORS-SOURCE-SET-DEPENDENCIES
check:
  - tests/cli_push_extensions.rs::a_dependency_plan_rejects_two_aliases_of_one_extension_before_any_import
  - src/config/source_dependencies.rs::scoped_build_expands_reversed_declarations_and_leaves_unrelated_extensions_out
  - src/config/source_dependencies.rs::external_sets_select_their_own_dependencies_once
  - tests/cli_project_exchange.rs::push_includes_external_dependencies_and_skips_the_external_artifact
  - src/config/source_dependencies.rs::a_diamond_builds_the_shared_base_once_in_stable_order
  - src/config/source_dependencies.rs::reports_the_closed_cycle_instead_of_a_dependent_branch
  - src/config/source_dependencies.rs::rejects_invalid_edges_and_ambiguous_roots_before_resolving_any_plan
  - src/use_cases/source_inventory.rs::dependency_aware_push_requires_a_scope_when_two_configurations_are_declared
  - src/use_cases/source_inventory.rs::dependency_aware_push_refuses_duplicate_platform_extension_names_in_the_load_plan
  - tests/cli_build.rs::scoped_push_preview_includes_the_declared_base_before_its_extension
  - tests/cli_build.rs::push_refuses_to_defer_application_of_a_dependency_plan
  - src/use_cases/generation_reader.rs::ibcmd_extension_applied_hash_requires_unique_active_matching_record
  - tests/cli_test.rs::scoped_yaxunit_filters_the_existing_extension_without_loading_dependencies
  - src/use_cases/run_tests.rs::scoped_yaxunit_rejects_ambiguous_or_conflicting_profile_addresses
---

# Отправка учитывает зависимости набора

Команда `push` исполняет прямые и транзитивные
зависимости набора перед самим набором. При выборе набора в план входят только сам
набор и объявленные зависимости. Общая зависимость нескольких наборов входит
один раз. Среди готовых к обработке наборов сохраняется порядок инвентаря.

`EXTENSION`, `EXTERNAL_DATA_PROCESSORS` и `EXTERNAL_REPORTS` могут ссылаться на
`CONFIGURATION` и `EXTENSION`. При непустом `dependsOn` среди прямых и транзитивных
зависимостей должна быть ровно одна конфигурация. Цикл, неизвестная или повторная ссылка,
ссылка на себя и нарушение этих условий отклоняются до вызова платформы.
При выборе внешнего набора DESIGNER `push` обрабатывает его зависимости,
а сам набор [пропускает](a-push-never-loads-an-external-set.md).

Если в проекте с зависимостями несколько
конфигураций, для отправки в ИБ требуется явно выбрать набор. Если план с объявленными
зависимостями называет одно расширение ИБ через несколько наборов, отправка отклоняется. Для этого сравниваются имена расширений из исходников без учёта
регистра по всему выбранному плану, включая неизменённые зависимости.
`push --no-apply` отказывается от плана с зависимостями до выбора исполнителя:
отдельный `apply` ещё не проверяет, какие зависимости загрузила эта отправка.
Без зависимостей сохраняется прежний выбор. Порядок обхода пакетов в `pull --all`, `make` и `download`
задаёт [инвентарь](configuration-packages-are-walked-in-the-inventory-order.md).

`test yaxunit --source-set` принимает только явную именованную файловую ИБ и набор расширения.
Имя расширения из описания набора задаёт фильтр YaXUnit. Для обновления базы вызывающая
сторона отдельно выполняет `push <набор>` и проверяет результат. Тесты не загружают
зависимости и не проверяют их актуальность.

При создании ИБ из выбранного набора через `ibcmd` применение расширения подтверждает
единственная активная запись в нативном списке с хешем применённой конфигурации,
совпадающим с повторно подтверждённым загруженным поколением.
