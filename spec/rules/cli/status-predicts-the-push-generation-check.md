---
id: INV.CLI.STATUS-PREDICTS-THE-PUSH-GENERATION-CHECK
check:
  - tests/cli_live_agent_portable.rs::file_main_switch_checks_the_record_tool_before_the_load
  - tests/cli_status.rs::status_predicts_the_push_generation_check
  - src/use_cases/status.rs::the_verdict_compares_within_the_tool_of_the_record
  - tests/cli_status.rs::status_where_push_does_not_load_with_this_executor_answers_null_with_a_reason
  - tests/cli_live_agent_portable.rs::status_reports_reusing_the_generation_agent
  - tests/cli_live_agent_portable.rs::status_checks_the_loaded_extension_by_its_metadata_name
  - tests/cli_build_agent.rs::push_status_and_pull_share_one_live_agent
---

# `status` сверяет поколение так, как сверит его `push`

`status` выбирает для ИБ исполнителя, которым `push` загрузил бы проверяемые наборы
без `--force`. С записью журнала поколений он сравнивает ответ той же сверкой, что
`push` перед загрузкой (`INV.USE-CASES.A-GENERATION-TOKEN-IS-COMPARED-WITHIN-ITS-OWN-TOOL`). Ответ
`moved_ahead` значит, что `push`, который грузит этот набор без `--force`, откажет
`non_fast_forward`; `unchanged` — что базу с последнего обмена не меняли. Где `push` этим
исполнителем проект не грузит, сверки нет: `comparison` — `no_answer` или `no_record`, причина
в `reason`. Для файловой основной конфигурации при переходе между `ibcmd` и агентом
или Конфигуратором `base.tool` называет инструмент записи. Его недостоверный ответ даёт
`no_answer`. Для основной конфигурации кластера и автономного сервера при несравнимых
токенах разных инструментов `status` отвечает `other_tool`. Перед загрузкой `push`
дополнительно сверяет такую запись инструментом записи и без его ответа отказывает.

Для расширений действует [сверка загруженного поколения](../use-cases/a-push-checks-the-loaded-extension-generation.md).
Если исполнитель или запись поколения расширения отличаются от `ibcmd`,
сравнение невозможно. В ответе будет `no_answer` с причиной.
В проекте DESIGNER с набором расширения для файловой ИБ без `attach` и явного
`providers.push` команду проверки поколений выполняет доступный `ibcmd`. Он проверяет расширения и сопоставимые записи основной конфигурации. Даже при совпадении исходников с памятью в ИБ
возможна неприменённая загрузка. Сам `push` может пропустить такой набор.
Ключ журнала — имя набора. Для запроса к `ibcmd` и сопоставления с составом ИБ
используется имя расширения из `Configuration.xml`. Если его нельзя прочесть,
поколение этого расширения не запрашивается, `status` возвращает `no_answer`
с причиной и продолжает проверку других наборов.

Если для чтения поколения выбран управляемый агент, `status` берёт его тем же
механизмом, что `push` и `pull`. У подготовленного исполнителя поколения есть квитанция
`provider`; `provider.endpoint.live` называет переиспользование и состояние агента после
закрытия сессии чтения поколения. Состав расширений агент поколения отдаёт в той же сессии
(`INV.USE-CASES.THE-GENERATION-AGENT-LISTS-THE-EXTENSIONS`), иначе его спрашивает свой исполнитель.

Источник: [`sources.html`](../../../docs/site/sources.html), раздел о состояниях пары.
