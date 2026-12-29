---
id: INV.USE-CASES.A-VANESSA-JUNIT-REPORT-LANDS-IN-ITS-RUN
check:
  - src/use_cases/run_tests.rs::va_manager_removes_sensitive_artifacts_and_preserves_safe_logs
  - tests/cli_test.rs::test_va_directs_nested_junit_directory_into_the_run
  - tests/cli_test.rs::test_va_creates_the_nested_junit_directory_when_the_template_lacks_it
  - src/use_cases/vanessa.rs::junit_dir_overlay_replaces_a_non_object_nested_report_section
  - src/use_cases/run_tests.rs::vanessa_refuses_a_junit_directory_outside_its_run
  - src/use_cases/run_tests.rs::vanessa_does_not_retain_a_link_to_another_runs_report
  - src/use_cases/run_tests.rs::vanessa_refuses_an_ambiguous_junit_fallback
---

# JUnit-отчёт Vanessa ложится в каталог своего прогона

`test va` направляет каталог JUnit-отчёта в каталог `junit` своего прогона в каждом поле
порождённых VAParams, откуда Vanessa Automation его читает: в верхнем
`КаталогВыгрузкиJUnit` и во вложенном `ОтчетJUnit.КаталогВыгрузкиJUnit`. Значения шаблона
в этих полях заменяются; вложенный объект создаётся, если шаблон его не задаёт или задаёт
не объектом, а прочие его ключи остаются. Так отчёт остаётся в артефактах прогона и
разбирается, какое бы поле ни читала установленная версия Vanessa.

Канонический путь отчёта и каждый путь при поиске должны оставаться внутри каталога
текущего прогона. Ссылка наружу считается ошибкой отчёта, а чужой файл не публикуется
как артефакт. Символические ссылки внутри текущего прогона поддерживаются.
Файл с несколькими жёсткими ссылками не подтверждает принадлежность прогону.

Если `report.xml` в корне прогона отсутствует, раннер принимает единственный XML-отчёт
из `junit` и его подкаталогов. При нескольких кандидатах результат содержит ошибку
`junit_malformed`, а артефакты остаются доступны. Регрессия неоднозначного поиска защищает выбор
в `resolve_vanessa_junit_path` от зависимости от порядка обхода каталога.

При отдельном менеджере Vanessa раннер изымает отчёт с известным секретом, сохраняет сводку и сообщает об ошибке при запросе экспорта.
