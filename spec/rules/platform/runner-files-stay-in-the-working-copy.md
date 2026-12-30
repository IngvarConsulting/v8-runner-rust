---
id: INV.PLATFORM.RUNNER-FILES-STAY-IN-THE-WORKING-COPY
check:
  - src/platform/process.rs::va_manager_temp_is_only_in_the_selected_child_environment
  - tests/cli_infobase.rs::infobase_check_needs_native_login_evidence_and_leaves_no_files
  - tests/architecture_guardrails.rs::the_runner_creates_nothing_outside_the_working_copy
  - tests/architecture_guardrails.rs::the_working_copy_guard_sees_every_spelling
  - tests/cli_live_agent_portable.rs::the_live_agent_lives_in_the_working_copy_and_comes_back_when_its_home_is_gone
  - tests/cli_live_agent_portable.rs::starting_a_live_agent_leaves_the_former_registry_untouched
  - src/platform/agent_keeper/client.rs::a_former_registry_record_is_ignored
  - src/platform/agent_keeper/client.rs::an_unidentified_keeper_blocks_a_second_launch
  - tests/agent_keeper.rs::stop_releases_and_removes_the_agent_and_its_record
  - tests/agent_keeper.rs::a_keeper_whose_home_is_gone_closes_itself
  - tests/agent_keeper.rs::the_keeper_names_its_home_in_the_working_copy
  - src/platform/live_registry.rs::the_registry_lock_is_held_by_one_holder_at_a_time
  - src/platform/live_registry.rs::a_listed_channel_lives_as_long_as_its_keeper
  - src/platform/agent_keeper/mod.rs::the_home_of_a_live_agent_is_a_function_of_the_working_copy_and_the_key
  - src/use_cases/agent_session.rs::a_failed_registry_lock_refuses_agent_start
  - src/use_cases/version_file.rs::a_full_dump_takes_the_description_out_of_the_stage_before_publication
---

# Всё, что создаёт раннер, лежит в рабочей копии

Файлы и каталоги, которые создаёт раннер, лежат в рабочей копии: в `workPath`, если их можно
пересоздать, или в `localPath`, если они должны пережить его удаление. В каталоги учётной
записи ОС (`%LOCALAPPDATA%`, `%APPDATA%`, `%ProgramData%`) и во временный каталог ОС раннер
не пишет, кроме исключений ниже.

- Живой агент — в `workPath/agent/live`. Его дом `<первые 16 знаков ключа>/` содержит запись,
  `AgentBaseDir`, текущий каталог агента, ключ хоста и журналы процесса агента. Рядом с домом
  лежат вывод и замок записи сторожа, а в `bin/` — копия раннера, из которой сторож запущен.
  Путь дома считает одна функция рабочей копии и ключа, и ею пользуются и сторож, и команда.
  Соль ключа живого агента и отпечатка учётных данных лежит в `localPath/agent`.
- Временные файлы лежат в `workPath/temp`.
- Текущий каталог агента Конфигуратора лежит в `workPath`: агент пишет в
  него файл настроек пользователя `1cv8u.pfl`
  (`INV.PLATFORM.A-MANAGED-AGENT-RUNS-IN-ITS-OWN-DIRECTORY`). Процессы, которых команда ждёт
  (пакетный Конфигуратор, `ibcmd`, EDT, `psql`), начинают в каталоге, откуда запущен раннер, как
  прежде: относительные пути команды считаются от него, а файлов в нём эти процессы не оставляют
  (пакетный Конфигуратор после `CREATEINFOBASE`, `/DumpConfigToFiles`, `/LoadConfigFromFiles` и
  `/UpdateDBCfg` из пустого каталога ничего в нём не оставил). Текущий каталог такого процесса —
  не место, где раннер создаёт файлы. Исключение — `infobase check`: текущий
  каталог процесса и его журнал находятся в приватном каталоге `workPath/temp`,
  который команда удаляет перед ответом. Это удерживает служебные файлы платформы.

Сторож живого агента держит своим текущим каталогом `workPath/agent/live`, а запущен он из
копии раннера в `bin/`. Поэтому на Windows, пока агент жив, рабочую копию не удалить, и на любой
ОС уборка рабочей копии начинается с `v8-runner agent stop`. Сторож, уходя, убирает дом агента;
вывод сторожа остаётся рядом. Если дом убрали, пока сторож жив, сторож уходит сам, доведя
начатое, а следующая команда ждёт его ухода и поднимает нового агента.

Общего файла учётной записи нет. Живых агентов учётной записи для `agent status
--all` и `agent stop --all` раннер находит по каналам их сторожей, а запись читает в доме,
который называет сам сторож. Поиск и запуск идут под замком учётной записи, который файлом
не является на Windows. Имена каналов на Windows общие для машины: другая учётная запись может
занять имя замка. Ошибка захвата замка прерывает запуск с указанием слоя `agent_start`.

Исключения:

- замок внешней файловой базы лежит рядом с базой, иначе другие рабочие копии его не увидят;
- файлы обмена на внешнем шлюзе `ibsrv`, у подключённого агента и на веб-сервере лежат там,
  где их читает точка входа, и убираются после каждой команды;
- на Unix сокет сторожа и замок реестра лежат в каталоге состояния учётной записи
  (`$XDG_STATE_HOME/v8-runner/keepers`), потому что путь сокета ограничен примерно 104 байтами.
  Данных там нет. На Windows каналы сторожей и замок реестра — именованные каналы, а не файлы;
- если путь каталога ключей в `workPath` не в ASCII, ключ хоста агента ложится во временный
  каталог ОС (`INV.PLATFORM.A-HOST-KEY-PATH-IS-ASCII`) и удаляется, как только агент открыл с
  ним первую сессию;
- фоновое удаление прежнего дерева выгрузки работает с текущим каталогом исполняемого файла
  раннера, который этот процесс и так держит: `workPath` и проект оно не держит;

Собственные кэши платформы 1С (`%APPDATA%\1C`, `%LOCALAPPDATA%\1C`) — не файлы раннера, и
правило их не касается. Раннер игнорирует реестр агентов версий 0.17.0–0.17.3
и оставляет его файлы на месте.

Для отдельного менеджера Vanessa и любого профиля с `session` раннер задаёт TEMP и TMP дочернего процесса внутри каталога прогона. Системные значения для выбора каталога не читаются.
