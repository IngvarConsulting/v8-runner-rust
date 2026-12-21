---
id: INV.USE-CASES.FORCE-NAMES-WHAT-IT-DESTROYED
check:
  - src/use_cases/convert_sources.rs::cancellation_while_previewing_an_output_directory_is_reported
  - tests/cli_dump.rs::force_names_what_it_destroyed
  - tests/cli_dump.rs::an_edt_pull_replaces_the_entire_project
  - tests/cli_convert.rs::a_convert_refusal_does_not_offer_a_truncated_command
  - tests/cli_external_full_pull.rs::accepted_external_full_pull_remembers_the_original_source_for_the_next_push
---

# При полной замене раннер называет прежние файлы

Пользователь сохраняет нужные файлы до выгрузки или преобразования.
У `pull` поле `losses` и сообщение называют число файлов прежнего каталога
и до 20 полных путей. Превью охватывает каталог целиком. Если при публикации
дерево остаётся на месте, отчёта о замене нет. При внешней публикации
состав определяется до кадра `ready`. В DESIGNER корневая опись, переносимая
при замене, не входит в отчёт. У `convert` замена файлов в явном каталоге
вывода требует `--force` и называет их в сообщении. Состояние репозитория
на эти решения не влияет.
