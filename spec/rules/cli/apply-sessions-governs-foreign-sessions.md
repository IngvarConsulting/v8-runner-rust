---
id: INV.CLI.APPLY-SESSIONS-GOVERNS-FOREIGN-SESSIONS
check:
  - src/use_cases/build_project.rs::designer_login_refusal_preserves_pending_generation_for_full_and_partial_loads
  - src/use_cases/apply/sessions.rs::clustered_batch_load_requires_a_complete_designer_lock_report
  - src/platform/connection.rs::unlock_code_is_specific_to_designer_and_yields_to_a_maintenance_window
  - tests/cli_web.rs::web_and_forced_file_updates_share_the_stand_lock
  - src/use_cases/apply/act.rs::a_direct_standalone_uses_the_native_termination_key_once
  - src/use_cases/apply/sessions.rs::a_cleanup_failure_is_reported_after_the_successful_apply
  - src/use_cases/sessions/maintenance.rs::only_the_matching_automatic_attempt_is_cleared_after_a_refused_deny
  - src/use_cases/apply/act.rs::http_termination_requires_platform_8_5_4
  - src/platform/ibcmd.rs::termination_messages_require_ibcmd_8_3_25
  - src/platform/file_base_hold.rs::an_update_releases_only_its_own_lock_even_on_failure
  - src/use_cases/apply/act.rs::a_server_apply_without_force_keeps_the_platform_refusal
  - src/use_cases/apply/act.rs::a_forced_apply_nobody_held_terminates_nothing
  - src/use_cases/apply/act.rs::a_cluster_refusal_without_executor_evidence_names_the_awake_rac_sessions
  - src/use_cases/apply/act.rs::a_forced_apply_refused_for_another_reason_neither_repeats_nor_terminates
  - src/use_cases/apply/act.rs::an_ibcmd_refusal_is_never_blamed_on_the_sessions_of_the_server
  - src/use_cases/apply/act.rs::a_refusal_names_where_its_evidence_came_from
  - src/use_cases/apply/act.rs::a_failed_retry_on_the_runners_file_ibsrv_names_its_restart
  - src/use_cases/apply/act.rs::a_file_base_held_by_a_session_is_refused_with_its_list_even_with_force
  - src/use_cases/apply/act.rs::a_file_base_open_in_the_designer_is_refused_as_designer_busy
  - src/use_cases/apply/act.rs::an_agent_update_always_forbids_dynamic_update
  - src/use_cases/apply/sessions.rs::the_agent_is_held_by_sessions_only_by_its_error_type_or_its_question
  - src/use_cases/apply/sessions.rs::a_sessions_refusal_names_the_connected_live_agents_and_agent_release
  - src/use_cases/apply/sessions.rs::a_plain_file_base_does_not_offer_termination
  - src/use_cases/apply/sessions.rs::a_busy_file_publication_does_not_offer_force_again
  - src/use_cases/apply/sessions.rs::a_relative_quoted_file_base_is_probed_where_the_platform_opens_it
  - src/use_cases/apply/sessions.rs::a_server_is_held_by_the_awake_sessions_of_its_own_list
  - src/platform/designer.rs::update_db_cfg_always_forbids_dynamic_update
  - src/platform/ibcmd.rs::config_apply_always_forbids_dynamic_update
  - src/platform/ibcmd.rs::config_apply_names_what_it_does_with_foreign_sessions
  - src/platform/session_list.rs::parses_the_measured_russian_list
  - src/platform/session_list.rs::parses_the_measured_english_list
  - src/platform/session_list.rs::parses_the_measured_lists_of_8_5_4_and_of_the_cluster
  - src/platform/session_list.rs::an_unrecognised_line_drops_the_whole_list
  - src/platform/rac.rs::an_infobase_id_and_its_sessions_are_read_from_the_answers
  - src/platform/ibsrv.rs::the_sessions_of_a_server_are_asked_by_its_pid_or_its_gate
  - src/use_cases/managed_stand/mod.rs::only_foreign_awake_sessions_of_a_server_hold_it
  - src/use_cases/managed_stand/mod.rs::a_target_without_its_own_server_list_gives_no_evidence
  - src/platform/file_base_hold.rs::a_foreign_lock_names_its_message
  - tests/cli_apply_sessions.rs::a_file_base_held_by_a_session_is_refused_with_the_session_list
  - tests/cli_apply_sessions.rs::force_does_not_end_sessions_of_a_file_base
  - tests/cli_apply_sessions.rs::a_push_held_by_sessions_keeps_the_load_and_names_the_same_push
  - tests/cli_apply_sessions.rs::a_file_base_open_in_the_designer_refuses_the_load
  - tests/cli_apply_sessions.rs::force_on_a_cluster_requires_administration_before_apply
  - tests/cli_apply_sessions.rs::force_nobody_held_names_no_terminated_sessions
  - tests/cli_apply_sessions.rs::a_sessions_message_without_force_is_refused
  - tests/cli_apply_sessions.rs::push_without_apply_takes_no_sessions_key
---

# `--sessions` решает судьбу чужих сеансов

`push` и `apply` принимают `--sessions disable|force` и `--sessions-message <текст>`; без
ключа — `disable`. `make` ключа не принимает: база сборки своя. `push --no-apply` его тоже не
принимает: применения нет.

**Признак.** Что базу держат, раннер решает по состоянию, а не по тексту платформы
(`INV.PLATFORM.PROSE-DEBT-ONLY-SHRINKS`). Сначала — улика исполнителя:

- у агента — `error-type` `InfoBaseExclusiveLockRequired` (или его вопрос
  «Отмена»/«Повторить», на который раннер отвечает «Отмена»);
- у файловой базы — блокировка файлов: `1Cv8.1CD` держит любой сеанс, `1Cv8.cgr` —
  Конфигуратор. Обновление с запретом динамического при любом сеансе файловой базы не проходит
  (замер #211), поэтому отказ исполнителя при занятой базе — отказ из-за сеансов.

Если улики исполнителя нет, у сервера раннер спрашивает его собственный список сеансов: у
кластера раннера (`cluster.managed`) — `rac session list`, у автономного сервера —
`ibcmd session list` для своего `ibsrv` (`standalone.managed`, по pid из записи)
и внешнего шлюза без отпечатка. При объявленном `standalone.host-fingerprint`
раннер получает список через `scop` после проверки ключа в том же соединении. Признак —
чужие живые сеансы в этом списке, и список отказа тогда оттуда. Не в счёт:

- спящие сеансы (`hibernate: yes`, например убитого клиента кластера): обновлению они не
  мешают, и платформа их в отказе не называет (замер #613);
- сеансы Конфигуратора (`app-id: Designer`): это сам раннер — агент, подключённый к базе, в
  том числе живой агент, оставшийся подключённым между командами: исполнитель, который не он,
  сначала отключает его (`INV.PLATFORM.A-LIVE-AGENT-STAYS-CONNECTED-BETWEEN-COMMANDS`); сеанс
  вышедшего пакетного Конфигуратора к моменту вопроса уже снят, — а чужой Конфигуратор
  держит блокировку конфигурирования, и загрузка отказывает раньше применения (замер #613);
- сеанс сервера администрирования (`app-id: RAS`): это вопрос самого раннера к кластеру.

Признак говорит, что базу держат живые сеансы, а не что отказ вызван именно ими: если
применение отказало по другой причине, пока открыт чужой сеанс, ответ — `infobase_sessions` с
текстом отказа исполнителя в конце. Освобождение базы не устраняет другие причины отказа. После `ibcmd` список сервера не спрашивают:
с прямым доступом к БД он сеансов сервера не видит и применяет мимо них (замер #613).

Список, который не получен (кластер не раннера, источник не ответил — у `ibsrv` над файловой
базой, где сеансов ещё не было, `ibcmd` отвечает rc=−1; через шлюз `ibcmd` сверяет ключ
хоста с `~/.ssh/known_hosts`, и с незнакомым ключом на Linux падает — замер #188, на Windows
проверен путь с заданным отпечатком ключа), признаком не служит: отказ остаётся отказом исполнителя. Так у пакетного Конфигуратора и `ibcmd` (общий код возврата) и у агента
SSH-шлюза автономного сервера, который отказывает из-за сеансов итогом `canceled` без
`error-type` (замер #613 на 8.3.27, 8.5.1 и 8.5.4.2028): `canceled` признаком не служит.

Текст отказа даёт только список сеансов и разбирается целиком или никак
(`INV.PLATFORM.LISTING-OUTPUT-IS-PARSED-FAIL-CLOSED`): список — сплошной блок строк после
заголовка до пустой строки (8.5.4 пишет за ней причину блокировки) или строки «по причине:»
(агент кластера повторяет за ней тот же список).

**Отказ `infobase_sessions`** (род `workspace`, выход 3): обновлению нужен монопольный
доступ, а базу держат сеансы. `error.sessions` называет базу (`base`, строка соединения без
пароля), сеансы (`list`: компьютер, код и название приложения, начало, пользователь и номер;
`null`, если список не получен или не разобран), `from_this_machine`, `terminable`,
блокировку начала сеансов `lock: {state: none|own|foreign|unknown, message}` и источник
признака `evidence`:

- `executor` — улика исполнителя или состояния базы (`error-type` и вопрос агента, блокировка
  файлов файловой базы, отказ СУБД из-за подключений, сеансы `rac` у `infobase create
  --recreate`, где другой причины отказа нет): отказ точно из-за сеансов;
  `executor_error: null`;
- `server_list` — улики исполнителя нет, а список сервера называет чужие живые сеансы: база
  занята, но причина отказа может быть другой; `executor_error` — отказ исполнителя как он
  есть (он же в конце `message`).

`next` — тот же вызов: с `--sessions force`, если сеансы можно завершить, иначе без ключей —
«закрыл, повторить». Если живые агенты раннера остаются подключёнными к этой базе, текст отказа
называет их и выход `v8-runner agent release`.

**Отказ `infobase_designer_busy`** (род `workspace`, выход 3). При загрузке `push`
распознаёт чужой Конфигуратор по блокировке файловой базы, а на кластере — по
[точному ответу](../wire/infobase-check-data.md) пакетного Конфигуратора в журнале
текущей полной или частичной загрузки до маскирования кода разблокировки и пароля.
Неоднозначный отказ сохраняется.
Сведения чужого сеанса из журнала в JSON не попадают. Поле `sessions` содержит
`list: null`, `terminable: false`. Поле `next` предлагает тот же вызов без ключей.
Раннер не закрывает Конфигуратор, поскольку там могут быть несохранённые правки.

**Принудительное применение.** Раннер готовит выбранную ИБ перед применением.
Остальные базы и их сеансы не затрагиваются. При ошибке и отмене раннер также
восстанавливает исходный режим доступа. Чужой запрет остаётся на месте.
Ошибка восстановления после успешного применения возвращается команде.
Память сохраняет факт состоявшегося применения.

- Внешний и управляемый кластеры обслуживаются через RAS. Раннер запрещает
  подключения и регламентные задания, завершает по UUID активные рабочие сеансы
  этой ИБ, применяет обновление и возвращает прежний режим. Спящие и защищённые
  служебные сеансы пропускает. Без доступа к администрированию применение не начинает.
- На автономном сервере раннер обращается к своему процессу по PID или к внешнему
  серверу через SSH-шлюз. Рабочие сеансы завершает адресно. Новые входы остаются
  возможны. Если объявлен только прямой шлюз, используется `-SessionTerminate force`
  Конфигуратора. Для управляемого файлового `ibsrv` при отказе после завершения
  сеансов без признаков занятости раннер предлагает `standalone restart`.
- Для файловой базы раннер создаёт временный `1Cv8.cdn`. Конфигуратор получает
  только `/UC` этого окна, даже при заданном `unlock-code`. Если клиент мешает применению, даём ему до минуты на штатное завершение.
  Прямые клиенты закрываются самостоятельно. Для файловой веб-публикации с 8.5.4
  доступен ключ завершения HTTP-сеансов у агента и Конфигуратора. При сохранении
  занятости управляемый Apache можно остановить на время применения и вернуть
  в прежнее состояние. При `--sessions force` на файловой ИБ с управляемым Apache
  `push` и `apply` держат замок стенда этой ИБ до конца команды.
  Чужой Apache раннер не останавливает. Если после `force` файловая
  база остаётся занята, раннер предлагает закрыть сеансы и повторить без `force`.

**Версии и результат.** Без `force` у `ibcmd config apply` действует
`--session-terminate=disable`. У `ibcmd` 8.3.24 ключа сообщения нет, с 8.3.25 он доступен.
Агенту раннер сообщение не передаёт. В `data.sessions` поле `terminated` называет
завершённые сеансы по списку перед завершением, пустой список означает отсутствие
завершений, `null` — список неизвестен. `lock` описывает режим при применении,
`message_delivered` — передачу сообщения при завершении, `managed_ras: true` — временный RAS.
