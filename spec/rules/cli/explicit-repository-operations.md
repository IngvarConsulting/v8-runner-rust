---
id: INV.CLI.EXPLICIT-REPOSITORY-OPERATIONS
check:
  - tests/cli_repo_file.rs::rejected_lock_keeps_the_error_and_reports_current_owners_once
  - tests/cli_repo_operations.rs::standalone_without_a_native_address_is_rejected_before_designer
  - tests/cli_help.rs::repo_operations_name_their_own_required_arguments
  - tests/cli_repo_operations.rs::cancellation_waits_for_designer_and_preserves_its_outcome
  - tests/cli_repo_operations.rs::binding_only_forces_the_requested_transition
  - tests/cli_repo_operations.rs::each_object_operation_passes_the_exact_selection_without_children
  - tests/cli_repo_operations.rs::invalid_selection_missing_comment_or_password_never_starts_designer
  - tests/cli_repo_operations.rs::preview_needs_no_repository_password_and_writes_nothing
  - tests/cli_repo_operations.rs::a_partial_failure_is_not_replayed_and_unavailable_locks_are_not_an_empty_list
---

# Раннер изменяет хранилище только по явной команде

Для `repo bind`, `unbind`, `lock`, `unlock` и `commit` проект задаёт платформу.
Базу выбирают через `--infobase` или `origin`. Для каждого рабочего вызова
Конфигуратор получает отдельные адрес, `--login` и пароль хранилища из
`V8_RUNNER_REPO_PASSWORD`. Пароли не попадают в ответ и журналы раннера.
При прерывании во время записи раннер дожидается результата и сообщает об отсрочке.
Превью не запрашивает пароль и не запускает платформу.

`bind` заменяет конфигурацию только с `--replace`, перепривязывает пользователя
только с `--rebind`. Лишь явный `unbind --force` разрешает принудительное
отключение. При ошибке состояние привязки может измениться частично.

Для работы с объектами обязателен непустой список полных имён `--object`.
Один рабочий вызов получает XML только этих объектов, без подчинённых.
`commit` требует непустой `--comment`, `unlock` не включает откат изменений.
После отказа Конфигуратора раннер сохраняет ошибку и по возможности показывает
текущие захваты с версией выбранной платформы. Повтора, компенсации и вывода
об успехе каждого объекта по коду процесса нет.

Источник — [#903](https://github.com/IngvarConsulting/v8-runner-rust/issues/903).
