---
id: INV.CLI.SECRETS-NEVER-REACH-THE-OUTPUT
check:
  - src/platform/designer.rs::an_interrupted_utf16_log_cannot_leave_the_password_on_disk
  - src/platform/process.rs::designer_quotes_only_credentials_in_the_connection_prefix
  - src/platform/process.rs::an_oem_refusal_and_a_utf8_refusal_keep_the_same_diagnostic
  - tests/cli_external_full_pull.rs::designer_receives_quoted_credentials_and_keeps_failure_logs_safe
  - src/platform/agent.rs::an_early_ssh_disconnect_keeps_the_reason_and_masks_credentials
  - tests/cli_external_full_pull.rs::agent_reports_the_ssh_disconnect_description_without_guessing_permissions
  - src/use_cases/dump_config.rs::an_ibcmd_login_refusal_keeps_the_export_error_without_a_full_retry
  - src/platform/process.rs::render_command_masks_the_password_inside_a_connection_string
  - src/platform/secrets.rs::masks_a_password_quoted_around_a_semicolon
  - src/platform/secrets.rs::masks_a_connection_string_password_that_holds_a_space
  - src/platform/secrets.rs::a_connection_string_shown_as_a_value_hides_the_password_and_the_user
  - src/platform/secrets.rs::a_space_inside_a_value_does_not_split_its_masking
  - src/platform/secrets.rs::masks_the_password_of_a_connection_string_quoted_as_a_whole
  - tests/cli_external_full_pull.rs::designer_failure_hides_the_infobase_password_for_a_cluster
  - tests/cli_external_full_pull.rs::designer_failure_hides_the_infobase_password_for_a_direct_gateway
  - tests/cli_external_full_pull.rs::designer_syntax_masks_diagnostics_after_parsing_the_issue
  - src/platform/process/command_file.rs::credential_keys_select_protection_even_for_a_literal_mask
  - src/platform/process/command_file.rs::command_file_quotes_the_address_and_encodes_c_only_once
  - src/platform/process/command_file.rs::a_private_file_failure_never_dispatches_plain_credentials
  - src/platform/process/command_file.rs::only_the_command_file_reaches_the_process
  - src/platform/process/command_file/windows.rs::a_waited_client_keeps_its_command_during_a_concurrent_sweep
  - src/platform/process/command_file/windows.rs::sweep_retries_a_locked_command_but_skips_a_live_client
  - tests/cli_launch.rs::an_awaited_epf_client_receives_credentials_only_in_the_command_file
  - tests/cli_launch.rs::a_detached_client_can_read_the_command_after_the_runner_exits
  - tests/cli_launch.rs::launch_failure_never_echoes_the_password_inside_the_connection_string
  - tests/cli_launch.rs::launch_dry_run_text_masks_credentials_and_says_nothing_was_dispatched
  - tests/cli_extensions.rs::extension_preview_never_echoes_the_infobase_password
  - tests/cli_extensions.rs::cluster_designer_invalid_list_output_does_not_echo_credentials
  - tests/cli_init.rs::server_infobase_create_never_echoes_the_connection_string_credentials
  - tests/cli_init.rs::a_failed_cluster_create_never_echoes_the_passwords
  - tests/cli_init.rs::cluster_creation_reports_the_masked_platform_log_without_guessing_the_cause
  - src/platform/secrets.rs::masks_the_dbms_and_cluster_passwords_of_a_creation_string
  - tests/cli_config_init.rs::init_in_a_new_worktree_redirects_the_copied_origin_and_keeps_it_as_upstream
---

# Пароль не появляется в выводе

Ни превью, ни квитанция, ни текст отказа, ни строка журнала не печатают пароль
информационной базы — ни отдельным значением ключа, ни внутри составленной строки
запуска, ни половиной закавыченного сегмента строки соединения. Это верно для всякого
показа составленных аргументов, а не только для того, на который смотрели. Так же скрыты
пароль СУБД и администратора кластера в строке `CREATEINFOBASE` (`DBPwd`, `SPwd`) — и в
показе аргументов, и в выводе платформы, который повторяет отказ создания базы в кластере.

Правило говорит о значении названного ключа. Пароль, приклеенный к ключу, которого
раннер не знает (`/Psecret`), отличим от постороннего ключа только по своему значению:
превью знает его из конфигурации и маскирует, а текст отказа строит платформенный слой,
который конфигурации не видит, и закрыть эту форму там нечем.

Когда адаптеры Конфигуратора и Предприятия передают распознанные реквизиты
(включая `/N`, `/P` и поля строки соединения), в argv программы `1cv8` или
`1cv8c` остаются только `/@` и путь к закрытому файлу команды. При ошибке
подготовки запуск с исходными аргументами запрещён. Превью и квитанция
показывают исходную команду с маской. Для агента, EDT и `ibcmd` способ
передачи не меняется.

До записи доступ ограничен владельцем. На Unix имя файла удалено до записи,
права дескриптора — `0600`. На Windows при ожидании раннер удаляет файл после
завершения, ошибки, отмены и тайм-аута. При запуске без ожидания отдельный
процесс удаляет файл после выхода клиента или подтверждения, что именно этот
клиент открыл заданный журнал. При аварии помощника следующий защищённый
запуск в том же рабочем каталоге убирает остатки после освобождения блокировки.
При аварии раннера клиент с ожиданием и пакетный Конфигуратор также удерживают
блокировку до закрытия унаследованного дескриптора.

При запуске Конфигуратора под Windows внутреннюю кавычку в значении `/N` или `/P`
раннер удваивает по синтаксису 1С. Агент получает оба значения как строки SSH.
При отказе выгрузки диагностические сообщения передаются с маской секретов, в том числе
вывод `ibcmd`, журнал `/Out` Конфигуратора и полученное описание разрыва SSH.
