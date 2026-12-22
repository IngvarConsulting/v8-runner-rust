---
id: INV.PLATFORM.AN-AGENT-REPLY-IS-READ-ONLY-AS-JSON
check:
  - src/platform/agent.rs::json_stream_accepts_whitespace_and_split_arrays_but_never_skips_prose
  - src/platform/agent.rs::protocol_replay_is_limited_to_reads_without_output_files
  - tests/cli_external_full_pull.rs::agent_json_recovery_during_setup_is_not_recursive
  - tests/cli_external_full_pull.rs::agent_json_recovery_replays_one_read_in_a_new_session
  - tests/cli_external_full_pull.rs::agent_json_recovery_stops_after_a_failed_reconnect_or_another_bad_reply
  - tests/cli_external_full_pull.rs::agent_json_recovery_never_replays_a_partially_delivered_read
  - tests/cli_external_full_pull.rs::agent_json_recovery_never_repeats_the_load_or_applies_it
  - src/platform/agent.rs::reply_outcome_is_decided_by_type_and_error_type_not_by_prose
  - src/platform/agent.rs::prose_in_place_of_a_message_array_is_an_invalid_reply
  - src/platform/agent.rs::prose_without_an_array_is_not_a_reply
  - src/platform/agent.rs::a_reply_cut_off_or_left_as_prose_at_the_end_of_the_session_is_an_invalid_reply
  - src/platform/agent.rs::a_banner_before_the_first_array_then_the_end_of_the_session_is_a_closed_session
  - src/platform/agent.rs::a_message_of_an_unknown_or_missing_type_is_an_invalid_reply
  - src/platform/agent.rs::a_reply_without_a_terminal_message_is_a_refusal
  - src/platform/agent.rs::an_error_without_an_error_type_is_still_a_refusal
  - src/platform/agent.rs::unknown_error_type_is_kept_verbatim
  - src/support/error.rs::an_unreadable_agent_reply_is_invalid_output_and_an_agent_refusal_is_a_platform_failure
  - tests/cli_agent_scenarios.rs::a_prose_reply_of_the_agent_fails_the_command_instead_of_succeeding
---

# Ответ агента читается только как JSON

Итог команды определяют тип итогового сообщения и поле `error-type`.
Текст `message` не определяет исход. До включения JSON допустимы баннер и
приглашение shell. Закрытие сессии на баннере означает `platform_failure`.

После успешного включения JSON допустимы только массивы сообщений и пробельные
символы JSON между ними. Массив может прийти частями, несколько массивов — вместе.
При первом постороннем байте вместо начала массива чтение прекращается сразу,
даже если дальше в том же фрагменте есть массив или канал остаётся открытым
без срока ожидания. Уже полученный посторонний текст после итогового массива
проверяется до выдачи результата. Некорректный JSON, сообщение неизвестного типа или без типа
и оборванный при закрытии канала массив также нарушают протокол.

При нарушении протокола во время команды раннер закрывает повреждённую
SSH-сессию. Он один раз открывает новую, включает JSON и восстанавливает
подключение к ИБ, если оно требовалось. При отмене или исчерпанной попытке
повторного восстановления нет. Только получение поколения и чтение свойств
расширений можно повторить один раз и только до передачи части ответа.

Загрузку, обновление БД, восстановление, команды с файловым результатом и
операции с неизвестными последствиями не повторяют. При записи раннер сообщает,
что результат отправленной команды неизвестен. Если повтор недопустим, связь
не восстановлена или ответ снова нарушил протокол, род и код отказа —
`invalid_output`. Результат повреждённого ответа в цель не переносят.

Ответ `error` с `error-type: AdministrationAccessRightRequired` означает, что пользователю
базы нужны административные права, в том числе при настройке прогресса. Это
[`environment_unavailable` со слоем `infobase_user`](../wire/an-environment-refusal-names-its-layer.md).
Описание разрыва SSH передаётся с маской секретов. Его текст не определяет род отказа.

Остальные отказы агента — сообщения `error` с `error-type` или без него, с незнакомым
значением, которое сохраняется дословно, — и массив без итогового сообщения остаются отказом
платформы, `platform_failure`.
