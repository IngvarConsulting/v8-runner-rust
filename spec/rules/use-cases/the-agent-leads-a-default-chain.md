---
id: INV.USE-CASES.THE-AGENT-LEADS-A-DEFAULT-CHAIN
check:
  - tests/cli_build_agent.rs::a_support_change_uses_a_protected_full_push
  - src/domain/capability.rs::the_agent_leads_the_file_and_cluster_chains
  - src/domain/capability.rs::a_whole_file_exchange_keeps_the_agent_ahead_of_ibcmd
  - src/config/model.rs::a_file_base_orders_push_and_pull_by_size_without_a_key
  - tests/contract_receipt.rs::every_operation_with_an_executor_answers_with_a_receipt
  - tests/contract_receipt.rs::a_file_base_picks_the_executor_by_the_size_of_the_operation
  - src/use_cases/build_project.rs::a_partial_main_does_not_hide_the_extension_that_needs_loading
  - tests/cli_live_agent_portable.rs::extension_plans_prefer_the_loaded_generation_without_releasing_the_agent
  - tests/cli_live_agent_portable.rs::status_checks_the_loaded_extension_by_its_metadata_name
---

# Агент возглавляет обычную цепочку исполнителей

У `push`, `pull` и `download` строка матрицы файловой базы — `agent`, `designer`, `ibcmd`, у
кластера — `agent`, `designer`. У `infobase dump` и `infobase restore` строка файловой базы и
кластера — `agent`, `designer`. У файловой базы `extensions` выбирает агента перед `ibcmd`. Агент ни в одной строке матрицы не помечен экспериментальным.

Без ключа `providers.*` у `push` и `pull` файловой базы порядок выбирает объём операции. Если
каждый набор, который команда загружает или выгружает, идёт целиком, порядок такой — `agent`, `ibcmd`, `designer`; если хоть один набор идёт по изменившемуся или выборкой — строка
как есть. Целиком идут `push --force`, `push --full`, отправка копии базы и набор
без снимка файлов или с изменением настроек поддержки либо поставки, а у проекта EDT — только `--force` и `--full`; у `pull` —
`--force` и выгрузка, которую план делает полной поверх каталога. Сужение формой проекта действует и здесь. Ключ `providers.*` объём не переписывает;
у кластера, автономного сервера и при подключённом агенте (`tools.designer_agent.attach`)
порядок строки не меняется. Квитанция умолчания, упорядоченного по объёму, называет причину
полем `reason` — `whole` или `by_changes`; у остальных квитанций поля нет.

У файловой ИБ в формате DESIGNER без `tools.designer_agent.attach` есть исключения.
Без ключа соответствующей операции доступный `ibcmd` идёт первым при
`extensions create --source-set` и при `push` без `--force`, если хотя бы одно
расширение в выбранном плане требует загрузки. Проверяется весь план с зависимостями.
Исполнитель один для всех его шагов. Неизменённое расширение при обычной отправке
порядок не меняет. При `--full` выбранное расширение загружается.
Превью показывает тот же выбор и не отключает агента.

В проекте с набором расширения [проверка поколений в `status`](../cli/status-predicts-the-push-generation-check.md)
предпочитает `ibcmd` независимо от локальных изменений. Явный `providers.push`
задаёт исполнителя проверки, `providers.extensions` — исполнителя чтения состава.

Если `ibcmd` недоступен, действует оставшаяся цепочка.
[Условие допуска загрузки расширения](a-push-checks-the-loaded-extension-generation.md)
сохраняется и для явного исполнителя.
