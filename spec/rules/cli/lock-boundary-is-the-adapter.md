---
id: INV.CLI.LOCK-BOUNDARY-IS-THE-ADAPTER
check:
  - tests/architecture_guardrails.rs::every_scenario_is_dispatched_under_the_workspace_lock
  - tests/cli_bootstrap.rs::clone_refuses_a_busy_workspace_before_writing_the_project
---

# Блокировку берёт адаптер команды, а не сценарий

Публичная команда, работающая с состоянием проекта под `workPath`, захватывает блокировку на границе адаптера; вложенные шаги идут под ней.

`dbms start|stop|restart` берут замок `workPath` только с `--clean-before-execution`.
Замок стенда нужен в обоих случаях (`INV.CLI.THE-LOCAL-LOCK-FOLLOWS-THE-WORKPATH-LOCK`).

`infobase check` использует только приватный каталог пробы.
Команда не работает с общим состоянием под `workPath` и не берёт замок.

`tools download --cache-only` работает с внешним кэшем без загрузки проекта.
Проверка и публикация записи идут под замком её пина, поэтому загрузки разных пинов
не требуют общего замка проекта.
