---
id: CTR.WIRE.QUALITY-VERIFY-DATA
version: 1
artifact: docs/schemas/command-data/quality-verify.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_quality.rs::portable_partial_plan_rebuilds_and_rejects_tampering
  - tests/cli_quality_run.rs::site_exports_only_registered_allure_and_detects_changes
  - tests/cli_quality.rs::saved_plan_preserves_analyzer_identity_and_source_lines
---

# Проверка пакета Quality Gate

`quality verify` сверяет прогон, ревизию и попытку с ожидаемыми значениями, проверяет состав, размеры, SHA-256 и связи вложений. При передаче `--manifest-sha256` команда также сверяет сам манифест. При расхождении команда завершается с ошибкой.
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
