---
id: INV.USE-CASES.PULL-STOPS-COUNTING-LOSSES-WHEN-DECIDED
check:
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

[Приёмка и границы](../../../specs/003-sync-cost/spec.md).
