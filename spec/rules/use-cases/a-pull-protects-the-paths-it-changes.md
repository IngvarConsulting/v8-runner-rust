---
id: INV.USE-CASES.A-PULL-PROTECTS-THE-PATHS-IT-CHANGES
check:
  - src/use_cases/dump_config/overlay.rs::overlay_checks_only_destinations_and_uses_the_index
  - src/use_cases/dump_config/overlay.rs::overlay_refuses_a_known_conflict_before_removals
  - src/use_cases/dump_config/overlay.rs::overlay_restores_a_late_edit_before_replacing_or_deleting
  - src/use_cases/dump_config/overlay.rs::overlay_preserves_both_versions_when_the_destination_reappears
  - src/use_cases/dump_config/overlay.rs::overlay_names_a_partial_publication_without_discarding_new_files
  - src/use_cases/dump_config/overlay.rs::overlay_rejects_a_root_replaced_during_the_platform_call
  - src/use_cases/dump_config/overlay.rs::overlay_refuses_a_replaced_root_and_leaves_both_trees_alone
  - tests/cli_pull_memory.rs::a_pull_keeps_an_unrelated_edit_and_the_next_push_sees_it
---

# Обычный pull сохраняет правки на затронутых путях

При обычной выгрузке DESIGNER по описи в рабочей копии Git через промежуточный каталог локальная правка за пределами
фактических записей и удалений не мешает переносу. Раннер проверяет всю область переноса
до изменения исходников. Конфликт, известный до переноса, оставляет исходники, опись
и память прежними. Правка во время выгрузки, включая промежуток между сверкой
и заменой либо удалением, должна сохраниться.
Нельзя записать её в память как результат платформы.

При полной замене без `--force` под защитой весь каталог. Согласие `--force`,
прямая запись по `--object` и замена проекта EDT сохраняют свои границы. Вне Git [проверка](replacing-a-user-directory-asks-first.md) охватывает весь каталог до выгрузки.

Резерв на том же томе не принадлежит стадии. Восстановление не заменяет занятые пути.
При частичном сбое ответ называет опубликованное и место оставшегося резерва.
В Unix старый дескриптор допускает запись после переименования, поэтому резерв
заменённых и удалённых файлов остаётся до ручной очистки. В Windows удаление
резерва требует последней сверки при запрете записи.

[Приёмка и границы](../../../specs/003-sync-cost/spec.md).
