---
id: CTR.WIRE.QUALITY-EXPORT-DATA
version: 1
artifact: docs/schemas/command-data/quality-export.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_quality.rs::portable_partial_plan_rebuilds_and_rejects_tampering
  - tests/cli_quality_run.rs::site_exports_only_registered_allure_and_detects_changes
---

# Экспорт результатов Quality Gate

`quality export` публикует новый каталог после проверки. В него входят входной план для повторной сборки отчёта, сводка и итоговые SARIF. Режим `site` добавляет зарегистрированные результаты Allure и их вложения. Текст модулей требует `--include-sources`.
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
