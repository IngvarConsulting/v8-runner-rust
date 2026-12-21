---
id: INV.USE-CASES.AN-AGENT-WRITES-A-DUMP-ONLY-THROUGH-A-LINK
check:
  - tests/cli_agent_standalone.rs::a_selected_agent_dump_stages_both_channels_and_replaces_only_its_output
  - src/use_cases/agent_session.rs::an_output_directory_without_a_link_is_refused_and_not_copied
  - src/use_cases/agent_session.rs::a_write_through_the_exposed_output_directory_lands_in_the_target
  - src/use_cases/agent_session.rs::a_junction_carries_writes_and_its_removal_keeps_the_target
---

# Агент пишет выгрузку только через ссылку

При локальном обмене агент пишет выгрузку по изменившемуся и выборку объектов
через ссылку на промежуточный каталог раннера. Подменять ссылку копией нельзя:
изменения остались бы в каталоге агента и не попали бы в защищённый перенос. Без ссылки `pull` отказывает
родом `environment` и называет другой путь.

При обмене по SFTP раннер получает файлы в промежуточный каталог после успеха команды.

На Windows без права на символические ссылки используется точка соединения: права она не требует
([замер](../../../references/1c/confirmed-runtime-measurements.md#агент-и-точка-соединения-windows)).
То, что агент только читает, можно выставить и копией, если ссылка невозможна.
