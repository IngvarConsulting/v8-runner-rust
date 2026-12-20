---
id: INV.USE-CASES.A-BATCH-PUSH-CHECKS-THE-GENERATION-BEFORE-APPLY
check:
  - tests/cli_external_full_pull.rs::a_push_applies_once_when_the_loaded_generation_matches_or_a_read_is_missing
  - tests/cli_external_full_pull.rs::a_push_keeps_its_load_unapplied_when_the_generation_changes_before_apply
  - tests/cli_external_full_pull.rs::a_push_without_apply_reads_the_loaded_generation_once
  - src/use_cases/build_project.rs::a_cancellation_while_reading_the_generation_after_a_load_stops_the_step
  - src/use_cases/build_project.rs::a_load_asks_the_generation_after_itself_only_when_the_answer_decides_something
  - src/use_cases/build_project.rs::a_generation_conflict_survives_a_failure_to_remember_the_loaded_sources
  - src/use_cases/exchange_guard.rs::a_copy_mark_is_memory_and_offers_no_pull
  - src/use_cases/agent_session.rs::a_token_of_another_tool_is_no_answer
  - tests/cli_build_agent.rs::a_managed_build_loads_and_updates_in_one_session_and_records_the_generation
---

# Пакетная отправка проверяет поколение перед применением

У набора с журналом поколений пакетный Конфигуратор и `ibcmd` после успешной загрузки
и перед автоматическим применением в одном `push` читают поколение одним исполнителем.
Изменение относительно состояния до загрузки допустимо. Если два ответа после загрузки
[сравнимы](a-generation-token-is-compared-within-its-own-tool.md) и различаются,
раннер останавливает отправку с `non_fast_forward` и обоими поколениями, даже при
`--force`. Применения и обновления описи нет. Загрузка состоялась, шаг сообщает
`applied: false`. Для записи неприменённой загрузки годится только первое наблюдение.
Повторная отправка без изменений не применяет отличающееся поколение.

При совпадении или отсутствии сравнимой пары применение запускается один раз.
[Журнал](a-load-records-its-generation-or-erases-the-record.md) получает итоговое
поколение по прежним правилам. Отмена при сверке останавливает шаг и стирает запись.
У набора без журнала, у `--no-apply` и в сессии агента дополнительных чтений нет.
[Ограничения для расширений](a-push-checks-the-loaded-extension-generation.md) сохраняются.
