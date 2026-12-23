---
id: CTR.CONFIG.V8PROJECT-SCHEMA
version: 20
artifact: docs/schemas/v8project.schema.json
check:
  - src/config/schema.rs::unlock_code_is_only_a_named_local_infobase_field
  - src/config/schema.rs::both_schemas_reject_removed_agent_settings
  - src/config/loader.rs::removed_agent_settings_are_unknown_in_both_layers
  - src/config/schema.rs::schemas_and_loader_reject_removed_server_settings
  - src/config/loader.rs::load_config_rejects_the_removed_mcp_section
  - src/config/schema.rs::generated_schema_artifacts_are_current
  - src/config/loader.rs::source_set_dependency_names_are_read_from_the_project_and_validated
  - src/config/source_dependencies.rs::configurations_cannot_declare_dependencies
  - src/config/source_dependencies.rs::external_sets_select_their_own_dependencies_once
---

# Опубликованные схемы конфигурации

**Что изменила версия 20.** В местном файле у именованной базы разрешён непустой строковый ключ `infobases.<имя>.unlock-code`. В прежней секции `infobase` он запрещён.

**Что изменила версия 19.** Проектный и локальный файлы отклоняют `tools.designer_agent.live` и `tools.designer_agent.live-max` как неизвестные поля.

**Что изменила версия 18.** Список `dependsOn` доступен расширениям, внешним обработкам
и внешним отчётам. Он ссылается на конфигурацию и расширения. У набора с зависимостями
ровно одна корневая конфигурация. Сама конфигурация зависимостей не объявляет.

**Что изменила версия 17.** Проектный и локальный файлы отклоняют секцию `mcp` и ключ `tools.edt_cli.auto-start`. Настройки `tools.client_mcp` сохранены.

Форма `v8project.yaml` и его локального слоя опубликована JSON-схемами — своей у
каждого файла. Базы объявляет местный слой картой `infobases`; проектный файл базы не
называет, а прежний ключ `infobase` помечен в каждой схеме как `deprecated` на один цикл
выпуска. Секция базы держит секцию `cluster`: адрес сервера администрирования `ras` и
уровни администраторов над пользователем базы — `user`/`password` кластера и `agent` с
`address`, `user`, `password` центрального сервера; все ключи необязательны. Схемы
порождаются из типизированной модели и обязаны совпадать с ней: расхождение
валит проверку, а не обнаруживается в редакторе пользователя. Артефакт обновляется
командой `UPDATE_CONFIG_SCHEMAS=1 cargo test generated_schema_artifacts_are_current`.

**Что изменила версия 16.** В объявлении набора проектного файла можно задать список
`dependsOn` с именами зависимостей расширения. Загрузчик проверяет граф до обращения
к платформе.

**Что изменила версия 15.** Схемы проектного файла и местного слоя больше не содержат
ключи `providers.syntax` и `providers.publish`. Загрузчик отклоняет их как неизвестные поля.
Схемы проектного файла и местного слоя получили ключ верхнего уровня `localPath` — каталог личного состояния рабочей копии,
по умолчанию `.local` (`INV.CONFIG.LOCAL-PATH-HOLDS-THE-PERSONAL-STATE`). Ключ `workPath` в схеме проектного
файла стал необязательным: по умолчанию `.build/v8-runner` (`INV.CONFIG.WORKPATH-DEFAULTS-TO-THE-BUILD-DIRECTORY`).

**Что изменила версия 14.** Ключ `providers.reset` назначает исполнителя команды `reset`:
Конфигуратор или `ibcmd` ([правило](../cli/reset-discards-the-unapplied.md)).

**Что изменила версия 13.** Ключ `providers.apply` назначает исполнителя команды `apply`:
строка матрицы та же, что у `push` ([правило](../cli/apply-is-a-separate-step.md)).

**Что изменила версия 12.** Секция базы местного слоя описывает тот же набор ключей, что и в
схеме проектного файла.

**Что изменила версия 11.** Ключ `standalone.gate` необязателен: автономный сервер
объявлен строкой прямого шлюза в `connection`, SSH-шлюзом или строкой и шлюзом вместе
(`INV.CONFIG.A-STANDALONE-TARGET-ACCEPTS-EITHER-GATE-KEY`). Описание `standalone.exchange`
называет канал нужным SSH-шлюзу без строки.

**Что изменила версия 10.** Секция базы местного слоя получила ключ сверх схемы проектного
файла; версия 12 его убрала.

**Что изменила версия 9.** Секция `push` больше не описывает ключ `partialLoadThreshold`:
схема его не допускает, а загрузчик отвергает по имени. Описания `cluster.ras` и
`cluster.agent.address` называют хост именем или IPv4: адрес IPv6 отвергается.

## Пример

```yaml
workPath: build
localPath: .local
format: DESIGNER
providers:
  push: ibcmd
source-set:
  - name: main
    type: CONFIGURATION
    path: src/cf
```
