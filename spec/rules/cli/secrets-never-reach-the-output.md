---
id: INV.CLI.SECRETS-NEVER-REACH-THE-OUTPUT
check:
  - src/use_cases/run_tests/va_privacy.rs::va_allure_exempts_only_numeric_result_and_container_times
  - src/use_cases/run_tests.rs::va_private_allure_checks_decoded_json_and_attachments
  - src/use_cases/run_tests.rs::va_private_allure_keeps_safe_files_until_abort_and_refuses_links
  - src/use_cases/run_tests.rs::private_allure_rechecks_exact_bytes_before_exporting_either_report
  - src/use_cases/run_tests.rs::va_manager_protects_run_before_writing_parameters
  - src/use_cases/run_tests/va_privacy.rs::va_manager_recognizes_connection_and_pwd_switches
  - src/use_cases/run_tests/va_privacy.rs::va_manager_checks_short_passwords_only_in_content_not_junit_metrics
  - src/use_cases/run_tests.rs::va_manager_isolates_batches_and_ignores_unrelated_temp_xml
  - src/use_cases/run_tests/va_temp.rs::va_manager_skips_hardlinks_and_continues_after_a_sharing_violation
  - src/use_cases/run_tests/va_privacy.rs::va_manager_masks_template_and_gherkin_secrets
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

Маскируется показ, а не передача: argv дочернего процесса несёт пароль как прежде.

При запуске Конфигуратора под Windows внутреннюю кавычку в значении `/N` или `/P`
раннер удваивает по синтаксису 1С. Агент получает оба значения как строки SSH.
При отказе выгрузки диагностические сообщения передаются с маской секретов, в том числе
вывод `ibcmd`, журнал `/Out` Конфигуратора и полученное описание разрыва SSH.

При отдельном менеджере Vanessa или в упорядоченном сеансе раннер удаляет временные параметры и исключает известные пароли профилей и шаги с паролем из диагностики.

Каталог прогона отдельного менеджера закрыт до записи параметров. Проверка
отчёта учитывает Pwd в адресах клиентов и /P и /Pwd в их параметрах.
Для JUnit проверка различает текст и служебные счётчики, длительности и даты.

Менеджер получает отдельный закрытый каталог временных файлов через TEMP, TMP и копию
параметров Vanessa. После успеха, ошибки, тайм-аута и обработанной отмены
раннер удаляет обычные BAT в этом каталоге без обхода вложенных папок.
Ошибку удаления раннер сообщает вызывающей стороне. Файлы по внешним
адресам из шаблона и общий временный каталог очистке не подлежат.

При отдельном менеджере или в упорядоченном сеансе Vanessa проверка до экспорта
охватывает файлы каталога `allure` текущего прогона, включая JSON и вложения.
Известный пароль или шаг с паролем в одном из файлов блокирует экспорт
обоих отчётов. Раннер удаляет приватный каталог Allure при отказе экспорта,
прерывании запуска или отсутствии пригодного JUnit. При ошибке удаления
он сообщает о ней. Ссылки на внешние файлы не дают права читать или удалять их.
В JSON результата и контейнера Allure проверка исключает только целочисленные метки времени `start` и `stop`. Для вложений исключений нет.
