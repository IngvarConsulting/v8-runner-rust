---
id: INV.PLATFORM.THE-CLI-STARTS-EDT-ON-DEMAND
check:
  - src/use_cases/init_project.rs::init_cli_interactive_remains_lazy_without_edt_commands
  - src/use_cases/init_project.rs::init_cli_shared_session_does_not_charge_startup_against_first_command_timeout
---

# CLI запускает общую сессию EDT по требованию

В интерактивном режиме раннер запускает сессию при первом обращении к EDT.
Сессия живёт в пределах одной команды. Команда без обращений к EDT её не запускает.
