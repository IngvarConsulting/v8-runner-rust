---
id: INV.CONFIG.THE-INFOBASES-MAP-LIVES-IN-THE-LOCAL-LAYER
check:
  - src/platform/designer.rs::a_short_unlock_code_preserves_structured_replies
  - src/platform/designer.rs::designer_unlock_code_is_masked_before_reporting_a_failure
  - src/platform/file_base_hold.rs::unlock_code_hint_needs_an_active_restriction_and_no_code
  - src/platform/designer.rs::designer_unlock_code_keeps_generation_and_masks_the_log
  - src/platform/enterprise.rs::launch_unlock_code_is_exclusive_to_designer_and_hidden_in_preview
  - src/platform/process.rs::designer_quotes_only_credentials_in_the_connection_prefix
  - src/config/loader.rs::unlock_code_follows_only_the_selected_name
  - src/config/loader.rs::unlock_code_conflict_is_refused_after_merging_layers
  - src/use_cases/config_init.rs::init_rejects_unlock_code_on_the_legacy_section_without_writing
  - tests/cli_infobases.rs::the_map_is_refused_in_the_project_file
  - tests/cli_config_init.rs::init_refuses_the_infobases_map_in_the_project_file_as_the_loader_does
---

# Карта `infobases` живёт только в местном слое

Карта `infobases` в `v8project.yaml` — отказ загрузчика, который называет местный слой;
`init` в таком проекте отказывает тем же отказом и ничего не записывает.

`unlock-code` разрешён только у именованной базы в местном файле. Загрузчик и `init`
отклоняют этот ключ в старой секции `infobase` до её преобразования в `origin`.
Код не переходит к другому имени или разовому адресу. Если в строке соединения
уже есть `/UC`, указание `unlock-code` даёт отказ без значения кода.

Код получает Конфигуратор при пакетном и интерактивном запуске, а также при запуске
управляемого агента. Раннер не передаёт его клиенту Предприятия, `ibcmd` или в SSH.
Журналы раннера, сообщения, превью и JSON не показывают значение. При интерактивном
запуске `launch designer --output <файл>` журнал пишет сам Конфигуратор. На этот
файл гарантия маскирования не распространяется. Без кода при отказе входа
подтверждённый действующий запрет в `1Cv8.cdn` позволяет подсказать ключ настройки.
Код выхода или локализованный текст сам по себе такого подтверждения не даёт.
