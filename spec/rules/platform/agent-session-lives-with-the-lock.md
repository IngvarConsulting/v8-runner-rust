---
id: INV.PLATFORM.AGENT-SESSION-LIVES-WITH-THE-LOCK
check:
  - tests/cli_live_agent_portable.rs::extension_reads_remove_the_private_one_shot_agent_directory
  - src/use_cases/transport.rs::extension_reads_only_lock_the_workspace_for_a_shared_agent_endpoint
  - tests/cli_live_agent_portable.rs::extensions_list_takes_the_live_agent_and_reports_no_prefix
  - tests/cli_live_agent_portable.rs::full_push_reconnects_before_apply_and_keeps_the_new_connection
  - tests/cli_live_agent_portable.rs::failed_disconnect_stops_before_connect_and_apply
  - tests/cli_live_agent_portable.rs::failed_reconnect_neither_applies_nor_repeats_the_load
  - tests/cli_build_agent.rs::an_agent_push_without_apply_leaves_the_update_to_apply
  - tests/cli_build_agent.rs::a_forced_extension_push_connects_and_loads_through_the_agent
  - tests/cli_build_agent.rs::a_managed_build_loads_and_updates_in_one_session_and_records_the_generation
  - tests/cli_build_agent.rs::a_build_without_changes_opens_no_session
  - tests/cli_build_agent.rs::a_push_with_nothing_to_load_leaves_the_early_agent_connected_without_work
  - tests/architecture_guardrails.rs::every_scenario_is_dispatched_under_the_workspace_lock
---

# Агентская сессия не живёт дольше замка

Исполнитель `agent` открывает сессию, когда ему есть что поручить. Сборка без изменений
сессии не открывает. Сессия начинается и завершается под замком рабочего каталога.
При опросе ИБ в `status` и прямом чтении `extensions list` или `extensions info`
с управляемым агентом на автоматическом порту замок нужен лишь тогда, когда
другой шаг опроса требует общей точки агента (`INV.CLI.STATUS-QUERIES-EACH-INFOBASE`). Сессия живого агента по-прежнему принадлежит одной команде,
а разовый агент получает отдельный каталог внутри `workPath/temp`.

`pull` с живым агентом открывает сессию в начале команды, пока
готовится (`INV.PLATFORM.A-LIVE-AGENT-STARTS-WHILE-THE-COMMAND-PREPARES`): отказ подготовки
закрывает её, не дав агенту работы; `push` подключает агента, только когда разбор нашёл
работу, а подключает его к базе, пока идёт разбор, — кроме отправки, у набора которой
поколение до загрузки сверяет инструмент записи своим процессом: тогда агента подключает сессия
после сверки (`INV.PLATFORM.A-LIVE-AGENT-STARTS-WHILE-THE-COMMAND-PREPARES`). Вложенная оркестрация идёт в той же сессии:
у сборки загрузка исходников и обновление конфигурации базы — два шага одного разговора, а не
два процесса.

Сессия обслуживает одну команду одной рабочей копии. Это её разговор с агентом у сторожа (`begin` … `end`). Процесс живого агента,
его сессию SSH и его подключение к базе держит сторож, и они живут дольше замка
(`INV.PLATFORM.A-MANAGED-AGENT-OUTLIVES-THE-COMMAND`,
`INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`). Разовый агент подключается к базе в начале сессии и отключается в конце.

После полной загрузки исходников основной конфигурации с немедленным применением
агент выполняет `common disconnect-ib` и `common connect-ib` в той же сессии.
Замки команды сохраняются. При отказе любого шага раннер останавливается до
применения и сообщает об отказе применения без повторной загрузки.
Частичная загрузка, расширения и `--no-apply` обходятся без переподключения.

Порядок сверки поколений сохраняется. Между отключением и подключением раннер
поколение не проверяет. Если внешний инструмент за это время заменит загруженную
конфигурацию, агент может применить чужие изменения.
