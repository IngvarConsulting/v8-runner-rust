---
id: INV.CLI.INFOBASE-CREATE-FOLLOWS-THE-TARGET-KIND
check:
  - tests/cli_init.rs::a_file_base_is_created_by_ibcmd_with_the_main_configuration_and_remembers_it
  - tests/cli_init.rs::init_designer_creates_infobase_and_skips_edt_workspace
  - tests/cli_init.rs::a_cluster_base_is_created_by_the_designer_with_the_client_server_string
  - src/platform/connection.rs::cluster_creation_quotes_a_dbms_server_with_a_port
  - tests/cli_init.rs::a_cluster_base_without_a_required_dbms_field_is_refused_before_the_platform_starts
  - tests/cli_init.rs::a_standalone_target_is_refused_with_the_recipe
  - tests/cli_init.rs::an_existing_file_base_is_refused_and_the_preview_names_it
  - tests/cli_init.rs::a_failed_ibcmd_create_that_left_a_base_names_the_directory_and_the_ways_out
  - tests/cli_init.rs::a_cluster_preview_names_the_target_without_dispatching_the_designer
  - tests/cli_init.rs::init_edt_imports_projects_in_configuration_then_extension_order
  - tests/cli_init.rs::a_file_base_of_an_edt_project_is_assembled_by_ibcmd_from_its_sources
  - tests/cli_push_generation.rs::a_base_created_by_the_runner_takes_the_first_push
  - tests/cli_infobase_owner.rs::infobase_create_records_the_created_base_for_this_copy
  - src/use_cases/init_project.rs::a_cancellation_deferred_by_the_creation_leaves_an_empty_remembered_base
  - tests/cli_infobase_recreate.rs::create_refuses_an_existing_base_with_the_recreate_advice_and_recreate_creates_a_missing_one
  - tests/cli_infobase_recreate.rs::a_recreate_preview_names_what_it_would_remove_and_touches_nothing
  - tests/cli_infobase_recreate.rs::a_file_base_can_be_created_empty_without_source_sets
  - tests/cli_infobase_recreate.rs::a_cf_creates_a_file_base_without_source_sets
  - tests/cli_infobase_recreate.rs::a_dt_creates_a_file_base_without_source_sets
  - tests/cli_infobase_recreate.rs::creating_from_dt_passes_a_spaced_file_target_as_one_platform_path
  - tests/cli_infobase_recreate.rs::a_dt_restore_replaces_only_the_file_address_and_preserves_platform_options
  - tests/cli_infobase_recreate.rs::a_dt_restore_accepts_quoted_file_addresses_with_semicolons
  - src/platform/process.rs::a_quoted_ibconnectionstring_reaches_the_windows_platform_with_doubled_quotes
  - tests/cli_infobase_recreate.rs::a_dt_restore_refuses_ambiguous_or_redirected_addresses_before_the_platform
  - tests/cli_infobase_recreate.rs::a_dt_restore_with_safe_raw_options_uses_only_its_own_license_log_and_masks_credentials
  - tests/cli_infobase_recreate.rs::a_failed_dt_restore_can_be_retried_at_the_same_target_without_publishing_partial_files
  - tests/cli_infobase_recreate.rs::a_dt_restore_never_overwrites_a_late_foreign_base_or_a_conflicting_sidecar
  - tests/cli_infobase_recreate.rs::a_dt_restore_refuses_publication_if_the_selected_path_junction_changes
  - src/use_cases/init_project/dt_publication.rs::published_guard_pins_both_new_and_existing_target_markers_until_drop
  - src/use_cases/init_project/dt_publication.rs::staged_dt_inherits_the_same_dacl_as_fresh_creation_in_both_targets
  - src/use_cases/init_project/dt_publication.rs::mismatched_integrity_policy_refuses_before_moving_the_staged_tree
  - tests/cli_infobase_recreate.rs::new_file_base_modes_refuse_an_existing_base_and_keep_its_owner
  - tests/cli_infobase_recreate.rs::invalid_new_file_base_arguments_are_refused_before_platform
  - tests/cli_infobase_recreate.rs::file_creation_refuses_a_target_in_its_own_memory_before_platform
  - tests/cli_infobase_recreate.rs::partial_file_creation_clears_old_memory_without_claiming_ownership
---

# Базу создаёт `infobase create`, и делает это по виду цели

`infobase create --source-set <SET>` готовит выбранные исходники и их
зависимости в отдельной файловой ИБ. В замыкании должна быть одна конфигурация
и могут быть расширения. Цель — отсутствующий каталог именованной ИБ под
существующим родителем. Любой занятый путь, включая пустой каталог, является
коллизией. После подтверждения применения каждого набора раннер публикует всю
ИБ без замены и сохраняет поколения для последующих защищённых команд.
Ключи `--empty`, `--input`, `--from` и `--recreate` с этим режимом
несовместимы. Повторяемый `--trust-extension <NAME>` отключает безопасный
режим только у явно выбранного расширения из замыкания. Защита от опасных
действий сохраняется.


Без `--from`, `--empty` и `--input` файловую базу `ibcmd` создаёт сразу с основной конфигурацией из исходников (`infobase create --import --apply --force`); запасной
исполнитель — Конфигуратор: `CREATEINFOBASE`, затем загрузка основной конфигурации и
обновление базы данных. В кластере Конфигуратор одной командой `CREATEINFOBASE` с
клиент-серверной строкой регистрирует базу и создаёт базу данных в СУБД, всегда с запретом
регламентных заданий (`SchJobDn=Y`); реквизиты берутся
из секции `dbms`, включая `locale`, и из `cluster.user` и `cluster.password`. Сервер СУБД с
портом задаётся как `server: "host port=N"`; раннер передаёт `DBSrvr='host port=N'`. Без
обязательного реквизита `dbms` — отказ до запуска платформы с именем ключа. Автономный сервер
получает отказ рода подбора с рецептом `ibcmd server config init` и `ibcmd infobase create`.
Превью базы в кластере предупреждает, что `CrSQLDB=Y` молча берёт существующую базу данных
с тем же именем, даже с чужой базой, и что неудача может оставить базу данных брошенной.

Для формата EDT команда создаёт ещё и рабочую область. Созданная база сразу записывается в
память: у файловой — набор, из которого она собрана, и первая отправка досылает остальное;
у базы в кластере, которую Конфигуратор создаёт пустой, и у файловой, чью сборку остановили
после создания, — только то, что база есть, и первая отправка полная. Созданную файловую
базу команда записывает в метку за своей копией. Существующая файловая база — отказ на тех
же правах, что у подъёма из снимка с созданием, и отказ советует `--recreate`.

`infobase create --recreate [--from X]` заменяет существующую базу этой копии: откладывает
прежнюю, создаёт новую обычным порядком и удаляет отложенное, а при неудаче возвращает его.
Ответ начинается шагом `infobase recreate` и несёт поле `removed`. Превью называет, чья база,
что было бы удалено и каких живых агентов раннер снял бы, и ничего не пишет. Что убирается и
когда команда отказывает, говорят `INV.USE-CASES.RECREATE-REMOVES-ONLY-THE-PLATFORM-FILES-OF-THE-BASE`,
`INV.USE-CASES.RECREATE-REFUSES-A-BUSY-BASE-BEFORE-REMOVING`,
`INV.USE-CASES.RECREATE-ROLLS-BACK-A-FAILED-CREATION` и
`INV.USE-CASES.A-MANAGED-RECREATE-DROPS-ONLY-ITS-OWN-DATABASE`. Через MCP ключа нет. Неудачное создание, после которого файл базы
всё же появился, называет оставленный каталог и выходы: удалить его и создать базу заново или
загрузить исходники поверх `push --force`. Копию другой базы делает `--from`
(`INV.CLI.INFOBASE-CREATE-FROM-COPIES-A-BASE`).

`infobase create --empty` создаёт пустую файловую ИБ, `--input <файл.cf>` — файловую
ИБ с применённой конфигурацией, `--input <файл.dt>` — файловую ИБ из снимка с данными.
Команда не требует наборов исходников и не импортирует рабочую область EDT.
Эти режимы взаимоисключаются друг с другом, с `--from` и с `--recreate`.
Входной файл остаётся неизменным. Отсутствие базы повторно проверяется под замком
перед запуском платформы. Каталог без `1Cv8.1CD` допустим. После успешного создания
из CF или DT память об исходниках прежней базы очищается. При сбое прямого создания
оставшаяся частичная ИБ названа в ответе, и память прежней базы очищается.

На Windows для `infobase create --input <файл.dt>` Конфигуратор восстанавливает снимок
в приватном промежуточном каталоге на томе цели. Раннер заменяет ровно один файловый путь
в `File=…` или `/F <путь>`, сохраняя известные параметры платформы (например,
`Locale`, `DBFormat` и `DBPageSize` в строке, `/L` и `/VL` в аргументах).
В `File="папка;часть"` точка с запятой внутри кавычек входит в путь.
Неоднозначные адреса, неизвестные ключи, дополнительные операции и подмена `/Out`
получают отказ до запуска Конфигуратора.
Публикация начинается после успешного
восстановления и проверки файла базы. Для отсутствующего каталога переносится целое дерево.
В существующий каталог без базы переносятся записи верхнего уровня, причём `1Cv8.1CD` идёт
последним. При совпадении имени публикация отказывает. Это сохраняет и прежние файлы,
и записи, появившиеся в каталоге во время команды. При откате раннер трогает только
записи, принадлежность которых этой публикации подтверждена.

Пока Конфигуратор восстанавливает снимок, доступ к промежуточному дереву ограничен
его владельцем и SYSTEM. При публикации раннер применяет к созданным файлам и каталогам
те же наследуемые права доступа (DACL), которые Windows дала бы при создании в итоговой
папке. Раннер не меняет права существующей папки и её соседних файлов. Если не удаётся
сопоставить владельца, группу или обязательную метку целостности, перенос не начинается.
При сбое применения прав после переноса раннер сообщает, что ИБ установлена, и
сохраняет прежнюю метку владельца и память.

До публикации отказ или подтверждённая отмена оставляет итоговую цель, её владельца
и память в прежнем состоянии. После подтверждённого совпадения опубликованной ИБ с выбранной целью раннер учитывает
владение и очищает прежнюю память под удерживаемыми дескрипторами каталога и `1Cv8.1CD`.
Если публикация состоялась, а привязка не подтверждена, ответ предупреждает об этом и
оставляет метку и память прежними. При неподтверждённом исходе переноса ответ называет
цель и сохранённую стадию. Если отмена приходит во время публикации, она откладывается
до её завершения или отката. При невозможности полной уборки или подтверждения состояния
цели ответ называет известные остатки и сообщает, требуется ли проверка перед повтором.

Исходники проекта EDT сперва переводятся в XML
(`INV.CLI.A-FILE-BASE-OF-AN-EDT-PROJECT-IS-ASSEMBLED-FROM-ITS-SOURCES`). Чего правило не
держит, держат правила с разрывом: запасной путь `rac` (`INV.CLI.A-CLUSTER-BASE-FALLS-BACK-TO-RAC`) и отказ на существующей базе в кластере
(`INV.CLI.AN-EXISTING-CLUSTER-BASE-IS-REFUSED-BEFORE-CREATION`).

Источник: [`cli.html#map`](../../../docs/site/cli.html#map),
[`sources.html#copies`](../../../docs/site/sources.html#copies), замер
[#181](../../../references/1c/confirmed-runtime-measurements.md).

Отказ автономного сервера с рецептом относится к серверу, который поднимаете вы. База `standalone.managed` создаётся
своим порядком: `INV.USE-CASES.A-MANAGED-STANDALONE-BASE-IS-CREATED-AS-A-FILE-BASE`.
