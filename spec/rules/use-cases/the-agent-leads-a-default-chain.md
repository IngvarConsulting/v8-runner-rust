---
id: INV.USE-CASES.THE-AGENT-LEADS-A-DEFAULT-CHAIN
check:
  - tests/cli_build_agent.rs::a_support_change_uses_a_protected_full_push
  - src/domain/capability.rs::the_agent_leads_the_file_and_cluster_chains
  - src/domain/capability.rs::a_whole_file_exchange_keeps_the_agent_ahead_of_ibcmd
  - src/config/model.rs::a_file_base_orders_push_and_pull_by_size_without_a_key
  - tests/contract_receipt.rs::every_operation_with_an_executor_answers_with_a_receipt
  - tests/contract_receipt.rs::a_file_base_picks_the_executor_by_the_size_of_the_operation
---

# Агент первый везде, где поддерживает операцию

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
