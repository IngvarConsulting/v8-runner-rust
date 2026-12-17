---
id: CTR.WIRE.REFUSAL-DATA
version: 2
artifact: docs/schemas/command-data/refusal.schema.json
check:
  - tests/cli_linked_launch.rs::guarded_push_rejects_changed_objects_unknown_input_and_preload_warnings
  - src/command_data.rs::generated_command_data_schemas_are_current
  - tests/contract_command_data.rs::a_refusal_before_dispatch_answers_in_the_shared_form
---

# `data` отказа до диспетчеризации

Эту форму печатает любая команда, отказавшая до того, как начала работу: вход не прошёл
проверку, платформа не запускалась, плана нет. Предмета у такого ответа нет, поэтому в
`data` только текст отказа — машинная часть причины живёт в `error` конверта.
Исключение для [защищённого push](push-data.md) по `--require-scope-stdin` —
также вернуть `scope_outcome` и при `no_write` обязательную `scope_reason`.
Без этого ключа поля области отсутствуют.

Форма общая для всех команд, и в перечне форм она объявлена отдельно от них: клиент
разбирает `data` до того, как узнал, отказали ему или нет, и обязан быть готов получить
её вместо формы команды.

## Пример

```json
{
  "message": "--name must be a non-empty 1C identifier"
}
```
