---
id: INV.USE-CASES.A-WORKING-COMMAND-DOES-NOT-START-A-SERVICE
check:
  - tests/cli_standalone_managed.rs::a_working_command_without_the_server_is_refused_and_names_the_next_command
  - tests/cli_standalone_managed.rs::start_without_an_infobase_names_infobase_create
  - tests/cli_cluster_managed.rs::push_without_the_cluster_is_refused_and_names_cluster_start
  - src/config/loader.rs::a_running_cluster_without_its_base_or_postgres_names_the_next_command
---

# Рабочая команда службу не поднимает

Команда, которой нужно открыть управляемую базу, при неподнятой службе отказывает до запуска платформы и
называет следующую команду. Служба не нужна для `make` и `convert` без базы.
`status` указывает причину недоступности в ответе об этой базе. Совет не ведёт в новый отказ: у ещё не созданной базы он называет
`infobase create`.
