---
id: INV.USE-CASES.THE-PROJECT-IGNORES-MACHINE-LOCAL-FILES
check:
  - src/use_cases/ignored_files.rs::leading_spaces_do_not_hide_a_missing_local_config_pattern
  - src/use_cases/ignored_files.rs::exclusions_do_not_override_appended_patterns
  - src/use_cases/ignored_files.rs::an_anchored_pattern_does_not_count_for_source_sets
  - src/use_cases/ignored_files.rs::an_enclosing_gitignore_does_not_replace_project_patterns
  - src/use_cases/ignored_files.rs::writes_every_pattern_into_a_new_gitignore
  - src/use_cases/ignored_files.rs::a_second_run_adds_nothing
  - src/use_cases/ignored_files.rs::a_nested_config_ignores_the_lock_from_the_project_dir
  - src/use_cases/ignored_files.rs::a_project_inside_a_larger_repository_keeps_the_root_gitignore_untouched
  - src/use_cases/ignored_files.rs::a_pattern_in_info_exclude_is_still_written
  - src/use_cases/ignored_files.rs::a_broad_mask_does_not_replace_the_explicit_lock_pattern
  - tests/cli_config_init.rs::init_ignores_project_local_files_once
  - tests/cli_config_init.rs::init_with_a_nested_config_ignores_the_lock_of_every_source_set
  - tests/cli_bootstrap.rs::clone_into_a_subdirectory_of_a_repository_writes_the_project_gitignore
---

# Проект не отдаёт в гит файлы одной машины

`init` и `clone` пишут в игнор местный слой конфига (`v8project.local.yaml`) и замок выгрузки
(`.dump-*.lock*`). Опись версий в игнор не пишется: в каталоги наборов раннер её не кладёт
(`INV.USE-CASES.THE-VERSION-FILE-LIVES-ONLY-IN-THE-RUNNER-MEMORY`).

Шаблоны пишутся в `.gitignore` каталога проекта — там, где ищутся наборы: у `init` это
каталог запуска, у `clone` — `--project-dir`; в гите и без него одинаково. Корень рабочей
копии выше проекта (монорепо, репозиторий в домашнем каталоге) раннеру не принадлежит, и
его `.gitignore` не трогается. Шаблоны без `/` действуют на любой глубине под каталогом
проекта: замок — в каталоге любого набора, местный слой — рядом с вложенным конфигом.
Раннер дописывает отсутствующие строки в файле проекта. Считается точная запись
без якоря или с префиксом `**/` после последнего исключения `!`. Маски, частные
настройки и правила из других каталогов не заменяют явные строки проекта.
