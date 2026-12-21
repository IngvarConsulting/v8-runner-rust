---
id: INV.CLI.THE-LOCAL-LOCK-FOLLOWS-THE-WORKPATH-LOCK
check:
  - tests/cli_cluster_managed.rs::cluster_commands_skip_a_busy_workspace_but_refuse_a_busy_stand
  - tests/cli_standalone_managed.rs::standalone_commands_skip_a_busy_workdir_but_refuse_a_busy_stand
  - tests/cli_standalone_managed.rs::start_without_an_infobase_names_infobase_create
  - tests/cli_web.rs::web_and_forced_file_updates_share_the_stand_lock
  - tests/cli_web.rs::only_managed_web_publish_skips_the_workspace_and_takes_the_stand_lock
  - tests/cli_dbms.rs::dbms_stop_skips_the_workspace_lock_and_preserves_logs
  - tests/cli_dbms.rs::dbms_refuses_a_busy_stand
  - src/use_cases/transport.rs::a_stand_command_takes_the_local_lock_after_the_work_path_lock
  - src/use_cases/transport.rs::aliases_of_one_external_database_share_only_the_stand_lock
  - src/use_cases/transport.rs::file_stands_share_the_bsp_id_or_the_canonical_directory
---

# Если нужны оба замка, `workPath` берётся перед замком стенда

Команды `start`, `stop` и `restart` у `dbms`, `cluster`, `standalone` и `web`,
`infobase create` для управляемого стенда и `web publish` для управляемого Apache
берут замок `<localPath>/infobases/<ключ>/.stand.lock`.

Для файловой ИБ с управляемым Apache `apply --sessions force` и `push --sessions force`
держат тот же замок на время всей команды, включая восстановление сервера.
Обычный `push --force` сам по себе этого замка не требует.

`start`, `stop` и `restart` у `dbms`, `cluster`, `standalone` и `web`
обходятся без замка `workPath`. На macOS `standalone start` и `standalone restart` дополнительно блокируют файловую ИБ.
Управляемый Apache при `web publish`, в том числе с `--delete` или `--prepare-debug`,
требует только замок стенда. Для внешнего сервера публикация сохраняет замок `workPath`
и обходится без замка стенда.

При создании ИБ управляемого стенда и принудительном обновлении, которому нужен замок
стенда, первым берётся замок `workPath`. Если он занят, `localPath` не создаётся.

Для внешней СУБД с заданными `dbms.server` и `dbms.name` ключ вычисляется по этой паре.
Адрес сравнивается без учёта регистра и лишних пробелов, имя БД — буквально
(`INV.USE-CASES.ONE-SERVER-OWNS-A-DATABASE`). При общем `localPath` разные имена ИБ
и разные учётные записи для одной БД дают один замок.

Для файловой ИБ у управляемого автономного сервера и управляемой веб-публикации
ключом служит UUID из первой строки `DoNotCopy.txt` рядом с `1Cv8.1CD`. Раннер
только читает файл. Если прочитать корректный ненулевой UUID не удалось,
ключ определяется по каноническому пути каталога ИБ. Это же правило действует
при создании файловой ИБ управляемого автономного сервера.

В остальных случаях, включая PostgreSQL раннера, ключом служит имя ИБ.

При общем `localPath` каждое имя ИБ должно указывать на одну и ту же базу во всех
одновременно используемых настройках. При такой привязке и разных `workPath`
(`--workdir`) команды могут параллельно менять независимые стенды. Вторая команда
для того же стенда получает `workspace_busy`. Замок памяти ИБ остаётся отдельным.

Записи чужого стенда в общем `localPath` проверяет сама команда
(`INV.PLATFORM.A-SERVICE-IS-TOLD-APART-BY-ITS-IDENTITY`).
`sessions deny`, `sessions allow`, `status` и другие команды, которые не меняют стенд,
его замок не берут.
