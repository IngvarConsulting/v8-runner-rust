---
id: INV.USE-CASES.EDT-KEEPS-TWO-CHANGE-CONTEXTS
check:
  - tests/cli_build.rs::build_edt_text_interleaves_export_stage_after_edt_log
  - src/use_cases/build_project.rs::edt_push_requires_positive_project_info
  - src/use_cases/build_project.rs::edt_push_rejects_a_registration_for_a_different_source_directory
  - src/change_detection/source_sets.rs::an_edt_designer_copy_lies_under_the_base_memory
  - tests/architecture_guardrails.rs::change_detection_never_reads_the_executor_choice
---

# У формата EDT две ступени состояния изменений

При выгрузке зарегистрированного проекта `push` сверяет Location из EDT с каталогом
выбранного набора исходников. При несовпадении или невозможности
подтвердить каталог через `project-info` операция отказывает до выгрузки и загрузки
этого набора. Это относится и к выгружаемому по имени служебному расширению. Прямой экспорт `make` использует путь набора.

Обнаружение изменений идёт по двум контекстам на набор: `edt-<набор>` решает, нужен ли
экспорт проекта в формат Конфигуратора, `designer-<набор>` — нужна ли частичная или полная
загрузка порождённых файлов. Для формата Конфигуратора контекст один.

Ступени говорят только о том, нужен ли шаг; чем грузить, решает выбор исполнителя.
