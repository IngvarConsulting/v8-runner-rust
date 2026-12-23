---
id: INV.USE-CASES.THE-PLATFORM-CHECKS-REPOSITORY-LOCKS
check:
  - tests/cli_push_generation.rs::repository_load_refusals_keep_platform_diagnostics_without_retry_or_password
  - tests/cli_push_generation.rs::repository_advice_follows_the_selected_set_and_infobase
  - tests/cli_push_generation.rs::a_partial_push_after_a_pull_with_unknown_removals_leaves_the_copy_and_says_so
  - tests/cli_pull_memory.rs::foreign_memory_advice_runs_as_written_against_the_same_base
---

# Захваты в хранилище проверяет платформа

Для базы под хранилищем действуют обычные проверки и порядок `pull` и `push`.
При этих операциях раннер не запрашивает состояние хранилища, не определяет подключение по тексту
ошибки, не захватывает и не освобождает объекты. Выгрузка не требует захвата.
Для просмотра есть команда [`repo locks`](../wire/repo-locks-data.md).
При отказе явных [операций над объектами](../cli/explicit-repository-operations.md)
раннер также пытается показать текущие захваты.
При частичной загрузке захваты проверяет платформа. Полную загрузку она отклоняет.
Раннер передаёт доступную диагностику с названными платформой объектами, скрывает
секреты и не повторяет отказавшую частичную загрузку как полную.

При отсутствии памяти и при расхождении поколений совет относится к тому же
набору и базе. Он поясняет, что `push --force` загружает данные целиком и для
конфигурации под хранилищем не подходит. Если совет предлагает `pull <SET> --force`,
он предупреждает о замене каталога и необходимости заранее сохранить местные правки.

Источник — [решение по обмену](https://github.com/IngvarConsulting/v8-runner-rust/issues/220)
и [замеры загрузки](../../../references/1c/confirmed-runtime-measurements.md#частичная-загрузка-в-базу-под-хранилищем).
