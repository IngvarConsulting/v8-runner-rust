---
id: INV.PLATFORM.A-LIVE-AGENT-IS-TAKEN-ONLY-BY-ITS-KEY
check:
  - src/use_cases/managed_stand/cluster.rs::a_kept_agent_cannot_reuse_cluster_login_after_switching_to_a_key
  - tests/cli_live_agent_portable.rs::the_unlock_code_reaches_only_the_agent_launch_and_changes_require_a_stop
  - src/platform/live_registry.rs::a_full_socket_queue_still_reserves_the_channel
  - tests/cli_live_agent_portable.rs::a_different_workspace_or_user_cannot_take_the_base_before_agent_stop
  - tests/cli_live_agent_portable.rs::concurrent_holds_from_two_workspaces_start_one_agent_for_the_base
  - src/platform/agent_keeper/client.rs::an_unidentified_keeper_blocks_a_second_launch
  - tests/cli_live_agent_portable.rs::extensions_list_takes_the_live_agent_and_reports_no_prefix
  - tests/agent_keeper.rs::other_credentials_leave_the_agent_running
  - tests/agent_keeper.rs::a_hold_with_other_credentials_leaves_the_agent_unheld
  - tests/agent_keeper.rs::an_attach_with_other_credentials_leaves_the_agent_idle
  - tests/cli_live_agent_portable.rs::a_password_change_requires_an_explicit_stop
  - src/use_cases/agent_session.rs::a_live_agent_of_another_build_has_another_key
  - tests/cli_live_agent_portable.rs::agent_stop_removes_the_live_agent_and_status_lists_it
  - tests/cli_live_agent_portable.rs::the_live_agent_lives_in_the_working_copy_and_comes_back_when_its_home_is_gone
  - src/platform/agent_keeper/mod.rs::the_home_of_a_live_agent_is_a_function_of_the_working_copy_and_the_key
---

# Живого агента берут только по его ключу

Ключ живого агента считается из строки подключения базы, версии платформы, пользователя
базы, `workPath`, версии и сборки раннера и учётной записи ОС. Сборку называет отметка
исполняемого файла (размер и время изменения): сторож другой сборки той же версии говорит
другим протоколом, и команда его не берёт. Команда берёт живого агента, только если
совпали все части ключа. Ключ — это HMAC с солью рабочей копии, а соль лежит в
`localPath/agent`, в каталоге, доступном только учётной записи. В открытом виде ключ не
хранится, потому что в строке подключения бывает пароль. Пароль базы и локальный код разрешения в ключ не входят.
Сторож проверяет отпечаток учётных данных, включая `unlock-code` и наличие
`cluster.key`. Путь к ключу и его содержимое в отпечаток не входят. При несовпадении он отказывает в работе,
подключении и удержании, сохраняя процесс и действующую сессию. При добавлении или удалении `cluster.key`, смене пароля, добавлении, замене или удалении кода
владелец выполняет `v8-runner agent stop`.

На одной машине в пределах учётной записи ОС база может принадлежать только одному
управляемому агенту. Перед запуском сторож под замком учётной записи проверяет каналы
других ключей и открывает свой канал. Если владелец уже есть, другой ключ, в том числе
из-за отличия `workPath`, означает отказ с указанием владельца. Чтобы сменить рабочую
копию, сначала выполняют `v8-runner agent stop` в прежней. Отключение от базы командой
`agent release` владельца не меняет. Если база действующего сторожа неизвестна, запуск
запрещён до выяснения владельца.

Агент привязан к рабочей копии. Его запись,
`AgentBaseDir`, текущий каталог и ключ хоста лежат в его доме в рабочей копии,
`workPath/agent/live/<первые 16 знаков ключа>`
(`INV.PLATFORM.RUNNER-FILES-STAY-IN-THE-WORKING-COPY`). Каталог состояния учётной записи
под `%LOCALAPPDATA%` не годится: агент с `AgentBaseDir` там не выгружает файлы с `--update` за
точкой соединения ([замер #735](../../../references/1c/confirmed-runtime-measurements.md)). Пока
живой агент жив, его сторож держит `workPath/agent/live` (на Windows рабочую копию тогда не
удалить): уборка начинается с `v8-runner agent stop`, а сторож, уходя, убирает дом агента.
Каталог, в который агент выгружает файлы конфигурации, раннер выставляет в его каталоге
ссылкой. Файл (`.cf`, `.dt`) агент по пути через ссылку не пишет,
поэтому для файла раннер создаёт настоящий каталог в каталоге агента и потом переносит файл в
`workPath`. Файлы агента не попадают в исходники проекта
(`INV.PLATFORM.A-MANAGED-AGENT-RUNS-IN-ITS-OWN-DIRECTORY`). Запись хранит путь базы в
каноническом виде. Сторож называет базу и свой дом по каналу ещё до готовности агента.
Для прежней версии базу определяют по записи, если подтверждена принадлежность сторожа.
При опросе ИБ и чтении расширений без замка рабочего каталога в ключ входит исходный `workPath`.
Сессию по-прежнему занимает одна команда
(`INV.PLATFORM.AGENT-SESSION-LIVES-WITH-THE-LOCK`).
