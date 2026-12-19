---
id: INV.CLI.A-FILE-BASE-IS-LOCKED-FOR-THE-WHOLE-COMMAND
check:
  - tests/cli_infobase_lock.rs::a_second_command_on_a_held_base_is_refused_at_once_and_names_the_first
  - src/use_cases/infobase_lock.rs::a_held_base_refuses_a_second_command_and_names_the_first
---

# Целевая файловая база занята на всё время команды

Команда, которая открывает целевую файловую базу, держит замок рядом с её каталогом всё своё время
и не ждёт освобождения занятой базы. В отказе раннер приводит последнюю записанную
команду и её рабочий каталог, если эти сведения доступны. После аварии до обновления
записи они могут относиться к прежнему запуску.
Замок действует на одной машине.

У [`infobase create --from`](infobase-create-from-copies-a-base.md) замок файлового
источника освобождается сразу после выгрузки и проверки DT.

Источник: [`sources.html#copies`](../../../docs/site/sources.html#copies).
