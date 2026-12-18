---
id: INV.USE-CASES.EXTENSIONS-LIST-TAKES-THE-LIVE-AGENT
check:
  - tests/cli_live_agent_portable.rs::extensions_list_takes_the_live_agent_and_reports_no_prefix
---

# `extensions list` при живом агенте берёт список у него

По умолчанию `extensions list` использует агента. Уже запущенный агент рабочей
копии отдаёт список без запуска второго процесса. У агента `name_prefix` равен
`null`, для подтверждения префиксов файловой базы можно выбрать `providers.extensions: ibcmd`.
Квитанция перечисляет только действительно пропущенных исполнителей.
