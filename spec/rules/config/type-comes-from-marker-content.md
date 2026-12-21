---
id: INV.CONFIG.TYPE-COMES-FROM-MARKER-CONTENT
check:
  - src/config/validate.rs::the_same_edt_project_cannot_be_built_by_two_sets
  - tests/cli_make_download_all.rs::nested_edt_sets_export_only_their_direct_projects
  - tests/cli_config_init.rs::config_init_detects_edt_extension_without_base_project_and_warns
  - src/use_cases/config_init.rs::detects_edt_external_aggregate_root_from_direct_child_projects
  - src/use_cases/config_init.rs::ambiguous_edt_external_root_is_not_detected
  - src/use_cases/config_init.rs::external_only_autodiscovery_fails_without_phantom_configuration
---

# Тип набора берётся из содержимого, а несоответствие названо

Определение типа опирается на содержимое маркер-файлов; неполный маркер даёт предупреждение
с причиной, а не молчаливую догадку. Корнем внешних обработок EDT становится каталог, в
прямых подкаталогах которого лежат опознанные проекты внешних обработок; если среди них
есть неопознанный проект, набора этот корень не даёт. Без набора конфигурации
автоопределение отказывает и не выдумывает его.

Корни внешних наборов EDT могут быть вложены. Каждый набор включает только проекты
из непосредственных дочерних каталогов. Состав определяет `scan_edt_external_root`.
Рекурсивный обход при сборке повторно экспортировал бы вложенные проекты, поэтому
проверка считает вызовы EDT для каждого проекта при отдельной и общей сборке.
Если один каталог проекта входит в два набора, проверка до сборки называет проект
и оба набора. Ограничения на пересечение с выходными каталогами сохраняются.
