---
id: INV.USE-CASES.FORCE-NAMES-WHAT-IT-DESTROYED
check:
  - src/use_cases/convert_sources.rs::cancellation_while_previewing_an_output_directory_is_reported
  - tests/cli_dump.rs::designer_force_reports_previous_files_only_in_preview
  - tests/cli_dump.rs::designer_force_replaces_files_without_a_loss_warning
  - tests/cli_dump.rs::an_edt_pull_replaces_the_entire_project
  - tests/cli_convert.rs::a_convert_refusal_does_not_offer_a_truncated_command
  - tests/cli_external_full_pull.rs::accepted_external_full_pull_remembers_the_original_source_for_the_next_push
---

# Когда раннер называет прежние файлы

Пользователь сохраняет нужные файлы до выгрузки или преобразования.
Встроенный `pull --force` в DESIGNER заменяет каталог без обхода прежнего дерева,
поля `losses` и предупреждения о прежних файлах. Это относится и к наборам `--all`.
В превью, при замене проекта EDT с `--force` и при внешней публикации раннер
указывает число прежних файлов и до 20 полных путей, если такие файлы есть.
При внешней публикации состав определяется до кадра `ready`. Корневая опись
DESIGNER, переносимая при замене, в отчёт не входит.

У `convert` замена файлов в явном каталоге
вывода требует `--force` и называет их в сообщении. Состояние репозитория
на эти решения не влияет.
