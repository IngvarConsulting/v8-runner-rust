---
id: INV.CLI.THE-LOCAL-LOCK-FOLLOWS-THE-WORKPATH-LOCK
check:
  - tests/cli_dbms.rs::dbms_only_needs_the_workspace_lock_for_cleaning
  - tests/cli_dbms.rs::dbms_refuses_a_busy_stand_before_cleaning_or_running
  - src/use_cases/transport.rs::a_stand_command_takes_the_local_lock_after_the_work_path_lock
  - src/use_cases/transport.rs::aliases_of_one_external_database_share_only_the_stand_lock
  - src/use_cases/transport.rs::file_stands_share_the_bsp_id_or_the_canonical_directory
---

# Если нужны оба замка, `workPath` берётся перед замком стенда

Команды `start`, `stop` и `restart` у `dbms`, `cluster`, `standalone` и `web`,
`infobase create` для управляемого стенда и `publish` для управляемого веб-сервера
берут замок `<localPath>/infobases/<ключ>/.stand.lock`.

`dbms start|stop|restart` без очистки берут только замок стенда.
С `--clean-before-execution` они, как и остальные перечисленные команды,
сначала берут замок `workPath`. Если он занят, `localPath` не создаётся.
Очистка журналов начинается только после захвата обоих замков.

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
