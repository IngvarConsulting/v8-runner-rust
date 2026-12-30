---
id: INV.CLI.A-REFUSAL-NAMES-THE-MISSING-CREDENTIAL-LEVEL
check:
  - src/use_cases/managed_stand/cluster.rs::external_prepare_borrows_only_the_exact_live_managed_cluster_registration
  - tests/cli_sessions.rs::sessions_list_uses_only_the_cluster_key
  - tests/cli_sessions.rs::cluster_key_refuses_conflicts_and_other_logins_before_rac
  - src/use_cases/managed_stand/cluster.rs::recreate_never_uses_anonymous_registration_with_a_cluster_key
  - tests/cli_sessions.rs::lock_commands_name_the_missing_credential_level
  - tests/cli_sessions.rs::versioned_rac_maintains_without_infobase_flags
  - src/platform/rac.rs::maintenance_requires_complete_rac_capabilities
  - src/platform/rac.rs::versioned_update_uses_the_observed_revision_and_only_cluster_credentials
  - tests/cli_init.rs::cluster_creation_without_diagnostics_suggests_credentials_conditionally
---

# Отказ называет недостающий уровень учётных данных

Уровней три: пользователь базы (`user` секции базы), администратор кластера
(`cluster.user`), администратор центрального сервера (`cluster.agent.user`). `sessions list`
и `sessions terminate` запрашивают уровень кластера. Отказ при отсутствии нужных
реквизитов называет уровень и ключ секции. На кластере без администраторов
операции выполняются без реквизитов кластера. Если они заданы, раннер их передаёт.

Для `sessions list` вместо пароля можно указать абсолютный путь `cluster.key`
вместе с `cluster.user`. Сочетание ключа с `cluster.password` запрещено.
Оба запроса списка баз и сеансов используют имя и путь к ключу. При отказе
раннер не меняет способ входа. Другие операции, требующие входа администратора
кластера, при указанном ключе получают отказ.

Для `sessions deny`, `sessions allow` и проверки окна перед передачей файлов
раннер требует пользователя базы, когда команды `info` и `update` принимают
ключи пользователя ИБ. Если нет ни `--infobase-user`, ни `--infobase-pwd`,
использовать только права кластера разрешено для подтверждённой версии
RAC 8.5.4 с поддержкой версий состояния.
Изменение передаёт `--data-version` из последнего чтения. Неполная справка,
отсутствие требуемой версии состояния или отказ в доступе останавливают
операцию без повторной попытки с другими правами. Выбор режима RAC не меняет
авторизацию Конфигуратора в базе.

На автономном сервере нужен только уровень базы. Для `infobase create` в кластере с администраторами нужны реквизиты
уровня кластера. Диагностику `CREATEINFOBASE` описывает правило
`INV.CLI.INFOBASE-CREATE-IN-A-CLUSTER-NAMES-THE-CLUSTER-ADMINISTRATOR`.

Источник: [`cli.html#map`](../../../docs/site/cli.html#map),
[`platform.html#t59`](../../../docs/site/platform.html#t59).
