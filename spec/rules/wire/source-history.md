---
id: CTR.WIRE.SOURCE-HISTORY
version: 1
artifact: docs/schemas/source-history.schema.json
check:
  - tests/cli_source_history.rs::project_history_shares_a_cursor_across_bases_but_never_reuses_the_v1_binding
  - tests/cli_source_history.rs::combined_project_push_rejects_a_foreign_nonce_before_import
  - src/cli/source_history.rs::generated_source_history_schema_is_current
  - src/cli/source_history.rs::history_requires_the_expected_request_and_binding
  - src/cli/source_history.rs::history_rejects_malformed_frames_and_falls_back_on_unknown_version
  - tests/cli_source_history.rs::wrong_nonce_and_unsafe_path_are_refused_without_advancing_history
  - tests/cli_source_history.rs::source_sets_keep_independent_bindings_and_positions
  - tests/cli_source_history.rs::silent_history_client_times_out_and_falls_back_to_independent_detection
  - tests/cli_source_history.rs::repeated_push_preview_checks_the_event_without_advancing_the_index
  - tests/cli_source_history.rs::cold_preview_leaves_no_index_for_the_next_process
---

# История исходников через stdin и stdout

`status`, `push` и подготовка `test` с `--source-history-stdio` используют
[JSONL v1](../../../docs/schemas/source-history.schema.json).
Без значения ключ сохраняет привязку к ИБ. Значение `=project` выделяет отдельную
привязку набора в общей рабочей копии. При этом раннер самостоятельно сверяет
исходники через Git или файловую систему даже при ответе о полном пустом интервале.
При `test --no-push` запросов нет. С `--json-message --events -` между запросами
могут идти события v2. Последний кадр — единственный `terminal` v1.
Каждый запрос называет набор, непрозрачную привязку, одноразовый nonce и
сохранённую позицию. Ответ той же привязки и nonce содержит эпоху, полноту,
границы и нумерованные события. Чужой ответ и опасный путь приводят к отказу.
При недоступности истории выполняется самостоятельная проверка.
Конечный кадр содержит результаты анализа и обычный конверт команды.
Превью не сдвигает сохранённую позицию. Обычный status не пишет индекс.

## Пример

```json
{"version":1,"phase":"history","nonce":"n","binding":"b","epoch":"one","from":7,"to":7,"complete":true,"events":[]}
```
