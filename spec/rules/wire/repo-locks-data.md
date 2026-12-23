---
id: CTR.WIRE.REPO-LOCKS-DATA
version: 1
artifact: docs/schemas/command-data/repo-locks.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_repo_locks.rs::preview_needs_no_project_password_or_connection
  - tests/cli_repo_locks.rs::network_locks_still_require_a_repository_password
  - tests/cli_repo_file.rs::file_locks_report_denied_access_without_data
  - tests/cli_repo_file.rs::file_locks_allow_concurrent_write_access
  - src/platform/repository/file.rs::rejects_changed_results_and_replacement_without_blocking_writers
  - src/platform/repository/file/container.rs::rejects_reused_data_and_index_pages
  - tests/cli_repo_file.rs::file_locks_use_os_access_and_the_name_at_the_captured_version
  - tests/cli_repo_file.rs::file_unlock_without_a_new_version_removes_the_lock
  - tests/cli_repo_file.rs::file_locks_reject_unavailable_or_partial_data_even_with_an_owner_filter
  - tests/cli_repo_locks.rs::locks_join_names_by_id_before_filtering_and_refuse_partial_data
  - tests/cli_repo_locks.rs::empty_and_failures_are_distinct_on_both_transports
---

# `data` команды `repo locks`

Явный просмотр принимает каталог хранилища, адрес TCP или HTTP. Проект, база
и локальная платформа не требуются. Для TCP и HTTP на каждый запрос нужны
логин и пароль хранилища. Пароль поступает из `V8_RUNNER_REPO_PASSWORD`
и не выводится. При ошибке входа или адреса перехода к файлу нет.

Для каталога доступ определяют права ОС и сетевого ресурса. Раннер открывает
`1cv8ddb.1CD` только для чтения, без входа в 1С. Получает сведения о текущих
захватах и именах. Пароль из окружения не используется. Чтение не блокирует запись. Ошибка доступа, обнаруженное
изменение при повторном чтении, неподдерживаемый формат или неполные данные исключают выдачу списка.
Превью не открывает файл.

Файл читается дважды без блокировок. Проверяются метаданные и идентичность файла.
Если писатель приостановлен, совпадение двух чтений не гарантирует законченной записи.

При `dry_run: true` запросов нет, пароль не нужен, `locks` равен `null`.
Успешное чтение возвращает `dry_run: false` и массив `locks`. Запись содержит
`object_id` (UUID), `name` (имя объекта), `owner` (имя владельца) и
`captured_at` (местное время захвата, как вернула платформа). `duration_ms`
измеряет время операции. Фильтр `--filter-owner` выбирает владельца без учёта регистра,
не меняя `--login`. Ключи `--login` и `--platform-version` обязательны во всех случаях.

Пустой массив означает, что для запроса нет захватов. При отказе входа,
отказе в доступе, ошибке соединения или неполных данных команда отвечает
ошибкой. Ни один запрос не захватывает, не освобождает и не изменяет объекты.

## Пример

Один объект захвачен для редактирования.

```json
{
  "dry_run": false,
  "duration_ms": 12,
  "locks": [
    {
      "object_id": "00000000-0000-4000-8000-000000000001",
      "name": "Товары",
      "owner": "Иванов",
      "captured_at": "2026-01-15T10:30:00"
    }
  ]
}
```

В превью список не запрашивается.

```json
{"dry_run": true, "duration_ms": 0, "locks": null}
```
