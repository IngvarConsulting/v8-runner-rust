---
id: INV.WIRE.A-FAILURE-AFTER-WORK-ANSWERS-IN-THE-COMMAND-FORM
check:
  - tests/contract_dispatch.rs::the_flag_says_whether_a_stub_executor_ran
  - tests/cli_publish.rs::publish_interrupted_after_webinst_started_answers_in_its_form
  - tests/cli_launch.rs::an_epf_wait_interrupted_after_the_client_started_answers_in_its_form
  - tests/cli_extensions.rs::extensions_info_that_fails_after_the_platform_ran_answers_in_its_form
  - tests/cli_agent_scenarios.rs::extensions_list_and_info_through_the_agent_read_the_structured_reply
  - src/use_cases/check_syntax.rs::a_project_that_misses_the_session_answers_by_the_work_mark
  - src/use_cases/result.rs::a_failure_answers_in_the_command_form_only_after_work
  - src/use_cases/result.rs::the_stamp_catches_a_failure_without_its_form_after_work
---

# Отказ после работы исполнителя отвечает формой команды

Если исполнитель уже получил работу, при отказе команда возвращает свою форму `data`.
Так вызывающий узнаёт, что работа началась, и может решить, стоит ли повторять команду.
Например, если один проект уже проверялся, а следующий не дождался сессии EDT,
команда возвращает форму `check`.
