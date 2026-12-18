---
id: INV.CLI.THE-MEMORY-LOCK-FOLLOWS-THE-WORKPATH-LOCK
check:
  - tests/cli_infobase_cross_platform.rs::designer_check_skips_memory_but_keeps_workspace_and_file_base_locks
  - tests/cli_project_exchange.rs::launch_skips_memory_but_keeps_workspace_and_file_base_locks
  - tests/cli_project_exchange.rs::launch_including_thin_with_wait_skips_server_memory
  - src/mcp/port.rs::thick_launch_reaches_via_validation_with_busy_memory
  - src/use_cases/transport.rs::a_write_command_takes_the_memory_lock_after_the_work_path_lock
---

# Замок памяти базы берётся после замка `workPath`

Память о базе лежит под `localPath` и общая для запусков с разными `workPath` (`--workdir`,
проекция с абсолютными путями). Команда, которая пишет базу, берёт замок
`<localPath>/infobases/<база>/.lock` после замка `workPath` и замка `localPath`, если берёт
его, и до замка файловой базы. Занятый замок — отказ `workspace_busy`. Занятый `workPath`
отказывает раньше, и память тогда не заводится. Команды чтения базы (`status --deep`,
`diff --against`) и команды, базы не открывающие, этого замка не берут. У базы, адрес которой
не распознан, памяти нет, и замка тоже.

В CLI и MCP проверка конфигурации Конфигуратором (`check`) и все варианты `launch`
обходятся без замка памяти файловой и серверной ИБ. Это относится и к ожиданию выхода
или готовности клиента. Замок `workPath` и обязательный замок файловой ИБ сохраняются.
Предпросмотр обходится без замков.
