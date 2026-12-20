---
id: INV.CLI.THE-BASE-LOCK-FOLLOWS-THE-WORKPATH-LOCK
check:
  - tests/cli_ibcmd_server_guard.rs::a_standalone_start_respects_an_inode_lock_through_another_directory
  - tests/architecture_guardrails.rs::the_file_base_lock_is_taken_at_the_command_boundary
  - tests/cli_infobase_lock.rs::a_busy_work_path_is_refused_before_the_base_lock
  - src/use_cases/transport.rs::dispatch_with_workspace_lock_stops_before_run_when_workspace_is_busy
  - src/use_cases/transport.rs::a_held_base_stops_the_dispatch_after_the_workspace_lock
---

# Замок базы берётся после замка `workPath`

Если нужны оба замка, команда сначала берёт замок `workPath`, затем замок файловой базы.
На macOS `standalone start` и `standalone restart` для файловой ИБ берут замок базы
после замка стенда, без `workPath`.

Источник: [`sources.html#copies`](../../../docs/site/sources.html#copies).
