---
id: INV.WIRE.A-RECEIPT-SAYS-WHETHER-THE-AGENT-WAS-LIVE
check:
  - tests/cli_live_agent_portable.rs::full_ibcmd_pull_uses_only_an_already_connected_generation_agent
  - tests/cli_live_agent_portable.rs::status_checks_the_loaded_extension_by_its_metadata_name
  - src/use_cases/context.rs::the_live_agent_receipt_lands_in_the_same_session_slot
  - tests/cli_live_agent.rs::a_second_command_reuses_the_live_agent
  - tests/cli_live_agent_portable.rs::three_bases_keep_their_agents_without_waiting_or_eviction
  - tests/cli_live_agent.rs::an_interrupted_command_removes_the_live_agent
  - src/use_cases/agent_session.rs::the_receipt_says_removed_only_when_the_keeper_removes_the_agent
  - src/use_cases/agent_session.rs::a_failed_request_names_its_own_reason
  - tests/cli_live_agent_portable.rs::a_receipt_says_removed_when_the_last_holder_left_during_the_command
  - tests/cli_live_agent_portable.rs::status_reports_reusing_the_generation_agent
---

# Квитанция говорит, был ли агент живым

Если команда работала через управляемого агента, в `provider.endpoint` есть поле `live`:

- `reused`: `true`, если команда взяла уже живого агента, и `false`, если подняла его сама;
- `holders`: держатели на момент ответа. Держатель с процессом записан как `pid` и
  `started_at`, держатель со сроком — как `until`. Если держателей нет, список пустой;
- `kept`: остался ли агент жить после команды;
- `reason` сообщает, почему агент не остался доступен. При прерывании посреди запроса
  это `interrupted`, при потере связи со сторожем — `keeper_failed`. Если агент снят
  после команды, сессия оборвалась или ушёл последний держатель, причина — `removed`.
  Значение `kept` учитывает ответ сторожа в конце сессии.

Поле `live` у всех форм лежит в одном месте: в `endpoint` той квитанции исполнителя
`provider`, через которую шла работа агента. Это `data.provider`, а у команд из нескольких
шагов — `provider` каждого шага. Его состав одинаков во всех формах.

У подключённого агента, шлюза, превью и отказа до подключения поля `live` нет.
