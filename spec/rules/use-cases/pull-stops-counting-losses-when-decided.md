---
id: INV.USE-CASES.PULL-STOPS-COUNTING-LOSSES-WHEN-DECIDED
check:
  - tests/cli_dump.rs::a_pull_counts_every_loss_across_the_sample_boundary_without_git
  - tests/cli_pull_all.rs::pull_all_reports_exact_losses_for_the_main_set
  - src/use_cases/destruction_guard.rs::cancelled_pull_loss_check_returns_no_report
  - src/use_cases/destruction_guard.rs::without_git_only_the_first_names_are_kept_but_every_loss_is_counted
  - src/use_cases/destruction_guard.rs::cancellation_after_the_last_named_loss_discards_the_partial_count
  - tests/cli_dump.rs::a_pull_answer_does_not_grow_with_the_losses
---

# В сообщении о потерях при pull число точное, список примеров ограничен

При отказе обычного `pull` достаточно первого найденного конфликта. При отсутствии
конфликтов проверяется вся затронутая область. Превью показывает до 20 примеров.
Для `--force` сохраняется предупреждение о потерях. При обходе без Git после
двадцатого имени раннер продолжает счёт без накопления остальных путей.
При отмене частичный результат отбрасывается.

Пока [форма pull](../wire/pull-data.md) и [форма pull --all](../wire/pull-all-data.md)
требуют точного `losses.count`, в него нельзя подставлять размер выборки или нижнюю
границу. Смена формы требует отдельного согласования. Правило не меняет `convert`.

**Проверка сценария.** Проверьте 0, 1, 20, 21 и 3 001 потерю. При отсутствии потерь отчёта нет. Иначе число точное, примеров до 20. Отмена не публикует частичный счёт.
