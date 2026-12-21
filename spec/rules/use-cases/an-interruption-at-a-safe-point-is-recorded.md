---
id: INV.USE-CASES.AN-INTERRUPTION-AT-A-SAFE-POINT-IS-RECORDED
check:
  - src/use_cases/artifacts.rs::make_stops_at_provider_selection
  - src/use_cases/load_artifact.rs::upload_stops_at_provider_selection
  - src/use_cases/run_tests.rs::test_stops_at_provider_selection
  - src/use_cases/run_tests.rs::test_without_push_stops_at_provider_selection
  - src/use_cases/interruption.rs::a_safe_point_cancel_is_a_cancellation_at_the_boundary
  - src/use_cases/run_tests.rs::run_tests_reports_cancelled_execution_before_first_safe_point
  - src/use_cases/run_tests/helpers.rs::a_build_prerequisite_stopped_by_a_cancellation_is_an_interruption
  - src/use_cases/load_artifact.rs::execute_reports_cancelled_status_before_load_probe
  - src/use_cases/load_artifact.rs::execute_reports_cancelled_status_at_update_db_cfg_safe_point
  - src/use_cases/artifacts.rs::run_artifacts_honors_interruption_before_export_safe_point
  - src/use_cases/infobase_export.rs::a_download_stopped_at_provider_selection_names_the_cancellation
  - src/use_cases/infobase_export.rs::cancelled_process_is_not_collapsed_into_generic_failure
  - src/use_cases/infobase_export.rs::provider_selection_observes_the_operators_interrupt
  - src/use_cases/infobase_export.rs::a_restore_cancelled_before_the_provider_stops_at_the_boundary
  - tests/architecture_guardrails.rs::a_cancellation_stop_is_recorded_only_by_its_owner
  - tests/architecture_guardrails.rs::the_cancellation_stop_guard_sees_every_bypass
---

# Прерывание на безопасной точке записано

В формах `test`, `upload`, `make`, `download`, `infobase dump` и `infobase restore`
прерывание, замеченное на безопасной точке, отвечает статусом `cancelled`, записью в
`execution.interruptions[]` с фазой `command_boundary` и рядом с ней ошибкой в
`execution.errors[]` с кодом `cancelled` — тем же, что код отмены в конверте, — и тем же
текстом, что у записи. Безопасная точка — собственная
проверка команды между шагами или отказ до работы исполнителя: платформе не отправлена ни одна
рабочая команда. Живой агент, поднятый, пока команда готовилась
(`INV.PLATFORM.A-LIVE-AGENT-STARTS-WHILE-THE-COMMAND-PREPARES`), точку безопасной оставляет и
живёт по обычным правилам живого агента. Работы команды такое прерывание не обрывает, поэтому фазу работы
запись не называет.

Статус, ошибку и запись ставит один владелец — `use_cases::interruption`; вне него
производственный код не строит ни запись `cancelled`, ни ошибку с кодом
`cancelled`.
