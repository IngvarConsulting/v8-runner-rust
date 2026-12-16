---
id: INV.CLI.MANAGED-SERVICES-RUN-ON-WINDOWS-AND-LINUX
check:
  - src/use_cases/managed_stand/standalone.rs::macos_admits_only_an_unprivileged_file_standalone
  - tests/cli_standalone_managed.rs::start_without_an_infobase_names_infobase_create
  - src/use_cases/managed_stand/mod.rs::other_systems_refuse_start_and_restart_without_starting_anything
  - tests/cli_dbms.rs::other_systems_refuse_start_as_the_environment
  - tests/cli_dbms.rs::linux_start_reaches_postgres_build_discovery
  - src/use_cases/managed_stand/cluster.rs::other_systems_refuse_the_cluster
  - src/use_cases/managed_stand/standalone.rs::linux_standalone_start_admits_an_ordinary_user
  - src/use_cases/managed_stand/standalone.rs::privileged_standalone_start_and_restart_leave_a_running_server_alone
  - src/use_cases/managed_stand/cluster.rs::under_root_no_service_of_the_stand_starts
---

# Службы стенда по ОС

На Windows и Linux раннер запускает `dbms`, `cluster`, `web` и `standalone`. На Linux это
делает обычный пользователь. От root запуск служб и `web publish` управляемой базы отказывают.
На macOS обычный пользователь может запустить только `standalone` над файловой базой
из `standalone.managed.db-path`. Запуск `dbms`, `cluster`, `web` и автономного сервера над СУБД
на macOS отвечает `environment_unavailable`.
Запуск или перезапуск `standalone` от root отказывает до
запуска или остановки процессов. Запуск этих служб на остальных платформах отвечает
`environment_unavailable` до запуска процессов.

Подготовка собственного `dbgs` командой `debug-server start` использует
проверку владения адресом и ответ RDBG на Windows, Linux и macOS arm64.
Кластер запускает свой сервер отладки через `cluster start --debug` на Windows
и Linux. На Windows `debug-server start` может подтвердить принадлежность
кластерного `dbgs` выбранной регистрации. Управляемый автономный сервер
публикует адрес в `standalone status`.

`debug-server status` проверяет процесс и адрес собственного `dbgs`
по аренде, см. `CTR.WIRE.DEBUG-SERVER-STATUS-DATA`.
