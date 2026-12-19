---
id: INV.CLI.EXTENSIONS-DELETE-DEACTIVATES-THEN-DELETES
check:
  - tests/cli_infobase_cross_platform.rs::extensions_delete_asks_before_locks_and_takes_them_only_after_yes
  - tests/cli_extensions.rs::extensions_delete_refuses_before_any_write_without_confirmation
  - tests/cli_extensions.rs::extensions_delete_deactivates_before_deleting_the_confirmed_target
---

# `extensions delete` сначала выключает расширение, потом удаляет

`extensions delete --name <NAME>` снимает с расширения активность и только затем удаляет его. Данные
расширения при удалении теряются безвозвратно ([замер](../../../references/1c/confirmed-runtime-measurements.md)), поэтому подтверждение
спрашивает сам раннер и прямо называет эту потерю. До ответа `y` он не берёт замки
`workPath`, памяти ИБ и файловой ИБ. После согласия оба шага идут под обычными замками
команды записи. Предпросмотр подтверждения не требует. Оба шага выполняет `ibcmd`: вопрос
платформы об удалении раннер подтверждает сам через псевдотерминал, потому что ключа
подтверждения у `ibcmd` нет. Агент удаление после снятия активности не проходит, а у
пакетного Конфигуратора нет первого шага; они отвечают отказом, и разрыв назван в документах
по `INV.USE-CASES.AN-EXECUTOR-GAP-IS-NAMED-IN-THE-DOCS`.

Источник: [`platform.html#t42`](../../../docs/site/platform.html#t42).
