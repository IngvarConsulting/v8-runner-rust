---
id: CTR.WIRE.QUALITY-EXPORT-DATA
version: 1
artifact: docs/schemas/command-data/quality-export.schema.json
check:
  - tests/cli_quality.rs::epf_wait_failures_round_trip_without_launch_text
  - tests/cli_quality.rs::rendering_failure_keeps_exportable_native_results
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_quality.rs::portable_partial_plan_rebuilds_and_rejects_tampering
  - tests/cli_quality_run.rs::site_exports_only_registered_allure_and_detects_changes
  - tests/cli_quality.rs::saved_plan_preserves_analyzer_identity_and_source_lines
  - tests/cli_quality_run.rs::incomplete_allure_does_not_replace_a_step_verdict
  - tests/cli_infobase_cross_platform.rs::missing_allure_registration_keeps_native_test_failures
---

# Экспорт результатов Quality Gate

`quality export` публикует новый каталог после проверки. В него входят входной план для повторной сборки отчёта, сводка и итоговые SARIF. Режим `site` добавляет зарегистрированные результаты Allure и их вложения. Текст модулей требует `--include-sources`.
Для вложений требуется `--include-attachments`. Если регистрация Allure не удалась,
результат проверки сохраняется, а экспорт сайта завершается ошибкой.
Экспорт сверяет сводку с сохранёнными результатами перед публикацией.
Число файлов в `data.files` не включает манифест.

## Пример

```json
{
  "run_id": "build-42",
  "revision": "abc123",
  "attempt": 1,
  "kind": "diagnostics",
  "files": 2,
  "manifest_sha256": "4a6bbd048c20f7939aa30bd51819b5e137d9b1ac645b31445c66110d5a2a72f3"
}
```

Если сформировать представления не удалось, для экспорта остаётся `results.json`.
Формат 3 дополнительно сохраняет статус ожидания EPF и известное событие без текста диагностики.
Формат 2 сохраняет принадлежность результата команде и встроенный сбой тестов.
Без этих полей используется формат 1. Незавершённая проверка не публикует
частичные замечания как итоговый SARIF.
