---
id: INV.CLI.THE-MEMORY-LOCK-FOLLOWS-THE-WORKPATH-LOCK
check:
  - tests/cli_sessions.rs::session_changes_skip_the_workspace_but_keep_the_memory_lock
  - tests/cli_infobase_cross_platform.rs::test_without_push_skips_memory_but_keeps_workspace_and_file_base_locks
  - tests/cli_infobase_cross_platform.rs::designer_check_skips_workspace_and_memory_but_keeps_the_file_base_lock
  - tests/cli_project_exchange.rs::launch_skips_workspace_and_memory_but_keeps_the_file_base_lock
  - tests/cli_project_exchange.rs::launch_including_thin_with_wait_skips_workspace_and_server_memory
  - src/use_cases/transport.rs::a_write_command_takes_the_memory_lock_after_the_work_path_lock
---

# Замок памяти базы берётся после замка `workPath`

Память о базе лежит под `localPath` и общая для запусков с разными `workPath` (`--workdir`,
проекция с абсолютными путями). Команда, которая пишет базу, берёт замок
`<localPath>/infobases/<база>/.lock` после замков `workPath` и стенда, если они нужны,
и до замка файловой базы. Занятый замок — отказ `workspace_busy`. Если команда берёт замок
`workPath`, занятый каталог останавливает её до создания памяти. Команды чтения базы (`status`,
`diff --against`) и команды, базы не открывающие, этого замка не берут. У базы, адрес которой
не распознан, памяти нет, и замка тоже.

`sessions terminate`, `sessions deny` и `sessions allow` берут замок памяти и проверяют
занятость агента. `sessions list` пропускает обе проверки.

`test --no-push` (`--no-build`) обходится без замка памяти и сохраняет замок `workPath`.
Проверка конфигурации Конфигуратором (`check`) и все варианты `launch` обходятся
без обоих замков, включая ожидание выхода или готовности клиента при запуске.
Для файловой ИБ все эти команды сохраняют обязательный замок базы.
При подготовке ИБ перед тестами `test` берёт замок памяти на всю команду.
Предпросмотр обходится без замков.
