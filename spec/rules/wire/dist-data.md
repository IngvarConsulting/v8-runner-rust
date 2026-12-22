---
id: CTR.WIRE.DIST-DATA
version: 1
artifact: docs/schemas/command-data/dist.schema.json
check:
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/cli_dist.rs::dist_creates_one_package_with_each_previous_distribution_in_order
  - tests/cli_dist.rs::dist_preview_names_the_update_and_sources_without_creating_files
  - tests/cli_dist.rs::dist_preserves_previous_output_on_refusal_or_missing_artifact
---

# `data` команды `dist`

Поле `output` называет целевой файл поставки или обновления. Список `from` содержит
предыдущие поставки в порядке аргументов, у новой поставки он пуст. Квитанция
`provider` фиксирует выбор Конфигуратора.

Поле `provider_dispatched` сообщает, получил ли исполнитель работу. Только `published: true`
означает, что команда записала новый файл по указанному пути. В превью оба признака
равны `false`. При отказе после запуска ответ сохраняет форму команды и сообщает
`provider_dispatched: true` и `published: false`. Причину указывает `execution`.

## Пример

```json
{
  "output": "build/v3.cfu",
  "from": ["v1.cf", "v2.cf"],
  "provider": {"selected": "designer", "origin": {"kind": "default"}},
  "provider_dispatched": true,
  "published": true,
  "duration_ms": 2000,
  "execution": {"status": "succeeded"}
}
```
