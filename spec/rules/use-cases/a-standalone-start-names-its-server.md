---
id: INV.USE-CASES.A-STANDALONE-START-NAMES-ITS-SERVER
check:
  - src/use_cases/managed_stand/standalone.rs::web_readiness_is_independent_and_plans_never_probe_http
  - src/platform/ibsrv.rs::web_client_readiness_requires_html_at_the_publication_root
  - src/use_cases/managed_stand/standalone.rs::start_runs_the_server_and_names_its_addresses
  - src/use_cases/managed_stand/standalone.rs::a_second_start_names_the_running_server_and_starts_nothing
---

# `standalone start` называет поднятый сервер

Команда поднимает `ibsrv` базы из `standalone.managed` и отвечает, когда прямой шлюз принял соединение. После открытия прямого шлюза команда ждёт страницу встроенного веб-клиента.
Если HTTP ещё недоступен, сервер сохраняется и ответ показывает `http_ready: false`.
Статус заново проверяет страницу и владельца порта. Предпросмотр не проверяет HTTP.
Уже работающий свой сервер она называет и нового не запускает.
