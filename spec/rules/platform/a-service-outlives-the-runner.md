---
id: INV.PLATFORM.A-SERVICE-OUTLIVES-THE-RUNNER
check:
  - src/use_cases/managed_stand/mod.rs::a_service_that_would_not_survive_is_refused_as_the_environment
  - tests/cli_debug_server.rs::start_runs_the_debug_server_beside_the_client_and_stop_ends_it
  - src/platform/service.rs::a_hidden_service_writes_to_its_log_and_gets_a_real_pid
  - src/platform/service.rs::a_service_must_leave_every_job_before_running
  - tests/architecture_guardrails.rs::a_service_starts_only_through_the_process_executor_mode
---

# Служба переживает выход раннера

На Windows служба получает скрытую консоль и наследует только дескрипторы
стандартных потоков. Вывод идёт в журнал под `workPath`.

`platform/service.rs` создаёт процесс с `CREATE_SUSPENDED`. Если раннер входит
в Job, он запрашивает `CREATE_BREAKAWAY_FROM_JOB`. При вложенных Job успешное
создание допускает частичный выход. До `ResumeThread` раннер проверяет
`IsProcessInJob` для самого потомка. Продолжить работу может только процесс
вне всех Job.

Если выход запрещён или потомок остался хотя бы в одном Job, даже без
`KILL_ON_JOB_CLOSE`, код службы не выполняется. Созданный процесс раннер
завершает. Стенд возвращает `environment_unavailable`, для сторожа действует
[`INV.PLATFORM.A-CLOSED-JOB-REFUSES-THE-AGENT`](a-closed-job-refuses-the-agent.md).
