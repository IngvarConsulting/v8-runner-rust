---
id: CTR.WIRE.SOURCE-HISTORY
version: 7
artifact: docs/schemas/source-history.schema.json
check:
  - tests/cli_source_history.rs::staged_history_confirms_the_dump_before_replacement_and_preserves_late_edits
  - tests/cli_source_history.rs::unconfirmed_stage_never_replaces_sources_or_memory
  - tests/cli_source_history.rs::full_pull_preview_never_requests_a_staged_version
  - src/cli/source_history.rs::generated_source_history_schema_is_current
  - src/cli/source_history.rs::history_requires_the_expected_request_and_binding
  - src/cli/source_history.rs::history_rejects_malformed_frames_and_unknown_versions
  - tests/cli_source_history.rs::wrong_nonce_and_unsafe_path_are_refused_without_advancing_history
  - tests/cli_source_history.rs::source_sets_keep_independent_bindings_and_positions
  - tests/cli_source_history.rs::silent_history_client_times_out_without_scanning
  - tests/cli_source_history.rs::stalled_project_frame_times_out_without_scanning
  - tests/cli_source_history.rs::eof_before_lf_is_a_runtime_failure_even_after_a_complete_object
  - tests/cli_source_history.rs::large_reply_can_cross_utf8_and_the_total_idle_interval
  - tests/cli_source_history.rs::combined_push_stream_emits_v2_steps_and_one_terminal
  - tests/cli_source_history.rs::interruption_aborts_the_partial_project_response
  - tests/cli_source_history.rs::combined_project_push_rejects_a_foreign_nonce_before_import
  - tests/cli_source_history.rs::source_history_rejects_a_value_on_the_flag
---

# Передача состава проекта через stdin и stdout

**Что изменила версия 7.** Встроенный `pull --force` одного набора DESIGNER
запрашивает наблюдение за закрытой стадией до замены. В JSONL v2 ответ `watch`
содержит `base=null`, начальную позицию новой эпохи `watch-` с номером 0, пустой
`paths` и `count=0`. При `status` и `push` над такой памятью `base` повторяет
позицию ИБ. За заголовком идут отсортированные уникальные пути `paths` и `count`.
Смена эпохи, уменьшение номера и непустая разница при равных номерах недопустимы.
Без подтверждения публикация или обычная загрузка останавливается. Превью
`pull` не запрашивает позицию.

**Что изменила версия 5.** Схема терминального ответа включает общий конверт
версии 15. Поле `error.target_present` относится только к `infobase restore`
и в этом протоколе не передаётся.

**Что изменила версия 4.** Терминальный ответ использует общий конверт версии 14 без кода `unsupported_value`.

`--source-history-stdio` без значения включает [JSONL v2](../../../docs/source-history.md)
для `status`, `push` и встроенного `pull --force`. С версии 6 команда `test` не принимает ключ и возвращает обычный отчёт.
Для каждой привязки раннер запрашивает состав однократно. Получатель возвращает
`project`, `watch` либо явно сообщает `unavailable`. Кадр занимает строку UTF-8 с LF.
При чтении `project` за полями заголовка идут `entries` и последним `count`.
Отсутствующие, повторные и неизвестные поля запрещены. Ошибка или обрыв канала
останавливает команду до загрузки. Время ожидания начала ответа и простоя при
чтении составляет 5 с. Общего лимита длительности потока нет.

События прогресса различаются по `event`, `at` и `command`. Заключительный
`terminal` содержит `analyses` и конверт `result`. Каждая запись анализа называет
привязку, набор, способ анализа, принятую и сохранённую позиции, число прочитанных
и повторно использованных хешей. Без запроса массив пуст.

## Пример

```json
{"version":2,"phase":"project","nonce":"n","binding":"b","base":null,"position":{"epoch":"one","number":7},"entries":[],"count":0}
```
