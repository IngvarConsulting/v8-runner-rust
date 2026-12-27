---
id: INV.USE-CASES.WHAT-COUNTS-AS-MEMORY-OF-THE-BASE
check:
  - tests/cli_push_generation.rs::a_generation_record_does_not_make_memory_of_another_pair_own
  - tests/cli_push_generation.rs::a_full_push_with_memory_of_another_base_is_refused_as_no_memory
  - tests/cli_push_generation.rs::a_base_created_by_the_runner_takes_the_first_push
  - src/use_cases/exchange_guard.rs::a_base_created_by_the_runner_is_remembered
  - src/use_cases/exchange_guard.rs::a_created_base_remembers_the_set_it_was_assembled_from
  - tests/cli_pull_memory.rs::first_full_pull_establishes_the_baseline_for_all_exporters
  - src/use_cases/exchange_guard.rs::a_copy_mark_is_memory_and_offers_no_pull
  - tests/cli_reset.rs::reset_creates_no_memory_of_the_base
  - tests/cli_reset.rs::reset_leaves_the_memory_of_another_pair
  - src/change_detection/analyzer.rs::memory_written_before_git_ids_is_no_memory_of_the_base
  - tests/cli_infobase_recreate.rs::a_failed_recreation_puts_the_old_base_back
---

# Что считается памятью о базе

Память о базе есть у каждого набора, который пойдёт в базу, отдельно: своя хеш-память этой
пары «база ↔ каталог», в том числе пустая, или, когда хеш-памяти нет, своя запись журнала
поколений, а без неё — признак копии базы, который пишет `infobase create --from`
(`INV.USE-CASES.A-COPIED-BASE-STARTS-WITH-A-FULL-PUSH`). Хеш-память, записанная для другой пары, хеш-память, которую не прочесть, и хеш-память,
записанная раннером до #575 (хешами SHA-256; хешер память хранит один на всю память),
памятью не считаются, даже рядом со своей записью поколения: первые не доказывают, что каталог
происходит от этой базы, хеши последней ни с чем не сравнить. После обновления раннера такой
набор один раз выгружается полным `pull --force`, который пишет новую память: до него `push`
отказывает `untracked_base`, `status` называет память `unreadable`.

Подтверждённая [позиция наблюдения](full-pull-avoids-a-tree-scan.md) с тем же владельцем
считается памятью ИБ без строк файлов. Потеря непрерывности запрещает обычный `push`.

Память пишут создание базы раннером — у набора, из которого база собрана, его дерево, у
каждого другого набора пустую хеш-память (`INV.CLI.INFOBASE-CREATE-FOLLOWS-THE-TARGET-KIND`),
у копии базы признак копии (`INV.CLI.INFOBASE-CREATE-FROM-COPIES-A-BASE`), —
полный `pull` (`INV.USE-CASES.FULL-PULL-RECORDS-THE-PUBLISHED-TREE`), выгрузка, о которой
инструмент ответил поколением, и удачный `push`. `reset` память не создаёт, а заменяет: свою
непустую хеш-память набора — пустой, перед откатом; чужую и нечитаемую не трогает
(`INV.CLI.RESET-DISCARDS-THE-UNAPPLIED`).

`infobase create --recreate` память о прежней базе стирает на точке невозврата — хеш-память,
файлы версий, журнал поколений и признак копии. Новую память записывает создание.
Если создание не удалось и прежняя база вернулась, её память остаётся стёртой: обмен с ней
начинается с `pull <SET> --force` или `push --force`
(`INV.USE-CASES.RECREATE-ROLLS-BACK-A-FAILED-CREATION`).

Решение владельца от 06.10.2026: чужая и нечитаемая память — отсутствие памяти.
