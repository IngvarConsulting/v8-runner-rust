---
id: INV.USE-CASES.PULL-STOPS-COUNTING-LOSSES-WHEN-DECIDED
check:
  - src/use_cases/replacement_files.rs::an_unreadable_entry_after_the_sample_is_not_counted_as_a_file
  - tests/cli_dump.rs::a_pull_preview_names_the_losses_and_touches_nothing
  - tests/cli_dump.rs::a_pull_counts_every_loss_across_the_sample_boundary_without_git
  - tests/cli_pull_all.rs::pull_all_reports_main_losses_only_in_preview
  - src/use_cases/replacement_files.rs::cancelled_pull_loss_check_returns_no_report
  - src/use_cases/replacement_files.rs::without_git_only_the_first_names_are_kept_but_every_loss_is_counted
  - src/use_cases/replacement_files.rs::cancellation_after_the_last_named_loss_discards_the_partial_count
  - tests/cli_dump.rs::a_pull_answer_does_not_grow_with_the_losses
---

# В сообщении о потерях при pull число точное, список примеров ограничен

Встроенная полная замена DESIGNER не требует полного чтения прежнего каталога.
В [сценариях с отчётом](force-names-what-it-destroyed.md) раннер считает файлы каталога,
сохраняя до двадцати примеров. При отмене частичный результат отбрасывается.
Если каталог для отчёта нельзя прочитать полностью, раннер сообщает об ошибке.

Пока [форма pull](../wire/pull-data.md) и [форма pull --all](../wire/pull-all-data.md)
требуют точного `losses.count`, в него нельзя подставлять размер выборки или нижнюю
границу. Смена формы требует отдельного согласования. Правило не меняет `convert`.

## Проверка сценария

В превью проверьте 0, 1, 20, 21 и 3 001 потерю. При отсутствии потерь отчёта нет. Иначе число точное, примеров до 20. Отмена не публикует частичный счёт.
