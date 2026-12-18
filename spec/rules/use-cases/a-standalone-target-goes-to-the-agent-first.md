---
id: INV.USE-CASES.A-STANDALONE-TARGET-GOES-TO-THE-AGENT-FIRST
check:
  - tests/cli_standalone_direct_gate.rs::a_designer_override_uses_the_direct_gate_when_both_gates_are_declared
  - tests/cli_standalone_direct_gate.rs::the_direct_gate_serves_what_the_ssh_gate_lacks
  - tests/cli_standalone_direct_gate.rs::upload_and_restore_plan_the_designer_by_the_direct_gate
  - tests/cli_agent_standalone.rs::a_direct_gate_address_next_to_the_ssh_gate_keeps_the_agent_first
  - tests/cli_agent_standalone.rs::without_the_direct_gate_a_standalone_server_has_only_the_agent
  - tests/cli_agent_standalone.rs::a_standalone_snapshot_without_the_direct_gate_is_refused_before_any_session
  - tests/cli_standalone_direct_gate.rs::without_the_ssh_gate_the_agent_is_not_offered
---

# Автономный сервер использует агента первым

Для `push`, `apply`, `pull` и `download` раннер выбирает агента через SSH-шлюз
при доступном канале обмена, затем Конфигуратор по прямому шлюзу `connection`.
Управляемый сервер предоставляет канал сам. Выбор учитывает возможности операции,
формат проекта и явную настройку `providers.*`. Для `download --state db`, `upload`,
`check`, `infobase dump` и `infobase restore` нужен прямой шлюз, для `extensions` нужен агент.
