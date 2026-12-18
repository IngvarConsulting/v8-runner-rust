---
id: INV.USE-CASES.A-PROJECTION-ACTS-AS-THE-WORKING-COPY-IT-NAMES
check:
  - tests/cli_infobase_cross_platform.rs::cold_yaxunit_creation_will_not_publish_over_a_late_target
  - tests/cli_project_exchange.rs::a_relative_working_copy_is_resolved_from_the_local_layer
  - tests/cli_project_exchange.rs::a_working_copy_that_does_not_declare_the_base_is_refused
  - tests/cli_project_exchange.rs::a_working_copy_in_the_project_file_is_refused
---

# Проекция указывает исходную рабочую копию

Ключ `working-copy` местного слоя проекции указывает исходный проект. Относительный
путь считается от каталога местного слоя. Проект должен существовать и объявлять ту же
файловую ИБ. Иначе команда отказывает до запуска платформы. В проектном файле ключ
не принимается.
