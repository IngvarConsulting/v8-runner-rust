---
id: INV.CLI.INFOBASE-CREATE-FROM-COPIES-A-BASE
check:
  - tests/cli_infobase_copy.rs::debugging_on_a_copy_of_the_base_leaves_the_neighbour_untouched
  - tests/cli_infobase_copy.rs::a_cluster_copy_is_created_by_the_designer_and_loaded_from_the_image
  - tests/cli_infobase_copy.rs::a_cluster_copy_preview_warns_that_an_existing_database_is_overwritten
  - tests/cli_infobase_copy.rs::a_preview_names_the_snapshot_and_a_wrong_source_is_refused
  - tests/cli_infobase_copy.rs::a_source_held_by_a_running_command_is_refused_before_the_snapshot
  - tests/cli_infobase_copy.rs::the_source_is_locked_during_dump_and_free_during_restore
  - tests/cli_infobase_copy.rs::a_copy_the_runner_cannot_open_names_the_users_of_the_source
  - tests/cli_infobase_copy.rs::a_copy_into_a_standalone_server_is_refused_with_the_recipe
  - tests/cli_infobase_copy.rs::a_failed_load_into_the_cluster_names_the_image_and_hides_the_passwords
  - tests/cli_infobase_copy.rs::a_failed_load_into_a_file_base_hides_the_passwords
  - tests/cli_infobase_copy.rs::a_file_copy_selects_ibcmd_and_refuses_an_unavailable_executor
---

# `infobase create --from` копирует базу

`infobase create --from <база>` создаёт базу этой рабочей копии как копию другой базы,
объявленной по имени в местном слое, с её данными и конфигурацией: снимает с источника образ
DT Конфигуратором (`/DumpIB`) в `workPath/copies/<база>.dt` и поднимает из него новую базу
через `ibcmd` на POSIX для файловой цели, через `/RestoreIB` без готового `ibcmd`, на Windows
либо по явному ключу `providers.infobase.create: designer`; базу в кластере создаёт `CREATEINFOBASE`, затем `/RestoreIB`.
Новую базу на автономном сервере команда не создаёт: отказ рода подбора называет рецепт
`ibcmd server config init` и `ibcmd infobase create`, и снимок не начинается. Источник, не
объявленный в местном слое, файловый источник без базы на месте и база, которую команда
создаёт, — отказ до платформы. Квитанция называет исполнителя создания новой базы.
Ключ `providers.infobase.create`, назначающий недоступного для этой цели исполнителя, —
отказ `validation` до снимка с именем ключа; названный ключом исполнитель не подменяется.

Команда берёт замок файлового источника после замков цели. Если источник занят,
команда возвращает `infobase_busy` до снятия образа и до замены цели при `--recreate`.
Во время выгрузки другие команды над источником получают `infobase_busy`.
Сразу после выгрузки и проверки файла DT раннер освобождает источник. Другая рабочая
копия уже может менять его, пока раннер создаёт цель из снятого образа.
Ответ называет источник и путь снимка
([форма](../wire/infobase-create-data.md)).

Превью и ответ копии в кластере предупреждают, как у `infobase create`
(`INV.CLI.INFOBASE-CREATE-FOLLOWS-THE-TARGET-KIND`), что `CrSQLDB=Y` молча берёт
существующую базу данных с тем же именем, и сверх того — что её данные заменит образ
источника. Отказа это не даёт: решение владельца от 07.10.2026 — предупредить, дальше
ответственность разработчика.

Неудачная загрузка образа в созданную базу кластера оставляет её без данных, и отказ называет
это и `infobase restore --input <образ> --replace`. Пароли новой базы и источника в
отказах загрузки скрыты.

Пользователи новой базы — пользователи источника. Новую файловую базу команда спрашивает о
поколении конфигурации; нет ответа — предупреждение, которое называет пользователей
источника и секцию базы, куда объявить их учётные данные.

Файловую базу из образа на POSIX создаёт общий исполнитель `ibcmd infobase restore`
(`INV.CLI.A-FILE-COPY-IS-CREATED-BY-IBCMD`). База в кластере создаётся в два шага
(`INV.CLI.A-CLUSTER-COPY-IS-CREATED-IN-TWO-STEPS`).

Источник: [`sources.html#copies`](../../../docs/site/sources.html#copies),
[`cli.html#map`](../../../docs/site/cli.html#map), замер «Загрузка информационной базы из
DT» и [#181](../../../references/1c/confirmed-runtime-measurements.md).
