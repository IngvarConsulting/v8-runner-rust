---
id: INV.USE-CASES.A-FAILED-LOAD-MARKS-THE-GENERATION-RECORD
check:
  - src/use_cases/build_project.rs::designer_login_refusal_preserves_pending_generation_for_full_and_partial_loads
  - tests/cli_push_generation.rs::after_a_failed_load_the_next_push_names_it_and_is_not_let_through
  - src/use_cases/build_project.rs::a_push_load_that_fails_after_a_deferred_cancellation_names_it
  - src/use_cases/exchange_guard.rs::a_load_refused_before_dispatch_keeps_the_previous_unapplied_generation
  - src/use_cases/build_project.rs::preparation_refusals_preserve_the_pending_generation_until_dispatch
---

# Неудачная загрузка помечает запись поколения

После неудачной загрузки поколение не записывается, и шаг ответа это называет. Неудачной
считается загрузка в основную конфигурацию; отправку, у которой загрузка удалась, а
применение нет, описывает `INV.USE-CASES.A-PUSH-WHOSE-APPLY-FAILED-KEEPS-THE-LOAD`. Запись того
же инструмента помечается как сделанная перед неудачной загрузкой (`failed_build`). Если
поколение базы с ней совпадёт, следующая отправка идёт как обычно; если разойдётся — она
отказывает `non_fast_forward` и говорит, что базу изменила неудачная загрузка или другая
копия, и первым выходом называет повтор загрузки `push --force`, а не «база ушла вперёд с
прошлого обмена».

Если ОС отказалась запустить частичный импорт `ibcmd` из-за длины команды или раннер
остановился при подготовке входных файлов или списка для исполнителя, загрузка не началась.
Прежняя запись поколения, в том числе отметка неприменённой загрузки, сохраняется.

Если при полной или частичной загрузке в кластер пакетный Конфигуратор сообщил
[точную причину отказа при входе](../cli/apply-sessions-governs-foreign-sessions.md)
`infobase_designer_busy`, запись в ИБ не началась. Прежнее поколение и отметка
применения сохраняются. Неоднозначный отказ загрузки по-прежнему даёт `failed_build`.
