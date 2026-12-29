---
id: INV.USE-CASES.A-BASE-CHANGED-DURING-A-DUMP-IS-NAMED-AND-NOT-REMEMBERED
check:
  - tests/cli_live_agent_portable.rs::full_ibcmd_pull_uses_only_an_already_connected_generation_agent
  - tests/cli_live_agent_portable.rs::full_ibcmd_pull_restores_the_agent_after_failure_and_never_mixes_readers
  - tests/cli_push_generation.rs::a_base_changed_during_a_pull_is_named_and_not_remembered
  - tests/cli_push_generation.rs::a_first_pull_that_saw_the_base_change_leaves_the_next_push_refused
  - tests/cli_push_generation.rs::a_pull_records_the_generation_it_saw_before_and_after
  - tests/cli_push_generation.rs::a_pull_without_an_answer_or_of_objects_leaves_the_record_as_it_was
  - src/use_cases/exchange_guard.rs::the_generation_after_a_dump_is_asked_only_when_it_decides_something
---

# Базу, изменённую во время выгрузки, называют и не запоминают

`pull` спрашивает поколение до выгрузки и после неё тем же инструментом. Одно и то же —
поколение записывается в память с операцией `dump`. Разное — базу правили во время выгрузки:
ответ это называет, а в память ложится поколение, которое было до выгрузки, и следующая
отправка видит расхождение и отказывает `non_fast_forward` — в том числе после первой
выгрузки, когда памяти о базе до неё не было. Без ответа до или после запись не меняется.
Для [неприменённой загрузки файлового main другой группой инструментов](a-generation-token-is-compared-within-its-own-tool.md)
сохраняется исходная запись. Предупреждение об изменении во время выгрузки остаётся.

При встроенном полном `pull` основной конфигурации файловой базы в формате DESIGNER
экспорт выполняет выбранный `ibcmd`. Если свободный живой агент своего ключа уже подключён
и набор ведёт журнал, оба чтения может выполнить агент. В журнал попадает инструмент
чтения. Если до экспорта взять агента, прочитать поколение или освободить базу не удалось,
оба чтения выполняет `ibcmd`. Если после экспорта агент не ответил, повторного чтения через
`ibcmd` нет.

Выборка объектов поколения не пишет: каталог с базой она не сводит. Набору без журнала
поколений, чью выгрузку не стерегут для хеш-памяти, ответ после выгрузки ничего не решает, и
он не спрашивается.

Источник: [`sources.html#runner`](../../../docs/site/sources.html#runner).
