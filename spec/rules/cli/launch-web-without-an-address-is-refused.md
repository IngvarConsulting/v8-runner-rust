---
id: INV.CLI.LAUNCH-WEB-WITHOUT-AN-ADDRESS-IS-REFUSED
check:
  - tests/cli_launch.rs::launch_web_without_a_declared_address_is_refused_with_the_reason
  - src/use_cases/launch_app.rs::standalone_web_launch_uses_the_probed_address_without_requiring_debug
---

# Открытие базы без объявленного адреса отклоняется

У встроенной публикации управляемого автономного сервера адрес берётся из статуса своего
процесса при `http_ready: true`, в том числе без отладки. Явный `web.url` имеет приоритет.
Без клиентского адреса команда отказывает и называет, что адрес появляется после публикации или задаётся вручную.
