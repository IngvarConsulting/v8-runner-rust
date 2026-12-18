---
id: INV.CONFIG.MAKE-ACCEPTS-ONLY-THE-EXECUTORS-OF-THE-BUILD-INFOBASE
check:
  - src/config/validate.rs::make_accepts_only_the_executors_of_its_throwaway_base
  - tests/cli_agent_scenarios.rs::make_through_the_agent_is_refused_with_the_download_step
---

# `providers.make` принимает только исполнителей базы сборки

Строка `make` матрицы от вида базы проекта не зависит: Конфигуратор, затем `ibcmd`.
`providers.make` принимает `ibcmd` и `designer`. `agent` снят — агент работает только с
базой проекта: валидация отказывает и называет выход `next` — `download`, который выгружает
пакет базы. Для `providers.make: ibcmd-rs` валидация сообщает, что исполнитель не поддерживает
`make`, и перечисляет доступных исполнителей. Оба отказа не называют вид базы.
