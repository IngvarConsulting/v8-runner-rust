---
id: INV.USE-CASES.GIT-DOES-NOT-SELECT-SOURCES
check:
  - tests/cli_pull_memory.rs::a_pull_over_local_edits_needs_no_git_and_the_next_push_skips
  - src/use_cases/source_changes.rs::an_edit_after_a_full_pull_was_published_stays_a_change
  - src/change_detection/analyzer.rs::disk_changes_are_independent_of_git_tracking_and_exclusions
  - src/change_detection/scanner.rs::git_control_files_are_excluded_at_any_depth_for_all_scopes
  - src/use_cases/dump_config/overlay.rs::overlay_ignores_repository_state_but_rejects_control_directory_writes
  - tests/cli_source_history.rs::project_and_disk_include_sources_hidden_by_git
  - tests/cli_status.rs::ignored_sources_remain_visible_to_status_and_push
---

# Git не определяет состав исходников

Правила игнорирования, состояние индекса, фильтры и доступность Git не меняют план
`status`, `push`, сборки `make` и подготовки `test`. В набор входят и новые
подсистемы вне учёта. Служебные файлы `.git`, `.gitignore`, `.gitattributes`
исключаются на любой глубине во всех областях. Одинаковые правила отбора действуют
при проверке переданного состава и при чтении каталога.

Команды раннера не запускают Git. Пользователь сохраняет свою работу до команды.
Выгрузка по описи [проверяет пути переноса](a-pull-protects-the-paths-it-changes.md).
