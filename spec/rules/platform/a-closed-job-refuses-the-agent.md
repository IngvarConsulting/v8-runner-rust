---
id: INV.PLATFORM.A-CLOSED-JOB-REFUSES-THE-AGENT
check:
  - tests/cli_live_agent_portable.rs::a_closed_job_refuses_download_and_hold_without_launching_an_agent
---

# Закрытый Job запрещает запуск сторожа

Если Windows Job завершает процессы при закрытии и не разрешает выход, сторож не
переживёт команду (`INV.PLATFORM.A-SERVICE-OUTLIVES-THE-RUNNER`). Когда требуется
запустить сторожа, обычная команда и `agent hold` возвращают `live_agent_job`
с выходом 2. Платформу в этом случае не запускают.

Под Unix ограничения нет: сторож выходит из группы процессов и из сеанса того, кто его
вызвал (`setsid`), так что отмена всей группы вызвавшего его не задевает.
