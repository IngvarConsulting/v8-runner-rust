---
id: INV.USE-CASES.A-REPLACED-TREE-IS-REMOVED-IN-THE-BACKGROUND
check:
  - src/use_cases/dump_config.rs::a_duplicate_stage_with_foreign_metadata_is_left_untouched
  - src/use_cases/dump_config.rs::a_duplicate_stage_is_never_restored_after_an_interruption
  - src/use_cases/dump_config.rs::duplicate_stage_cleanup_does_not_overwrite_a_colliding_backup_or_marker
  - tests/cli_pull_memory.rs::git_add_can_overlap_background_removal_after_a_full_pull
  - tests/cli_pull_memory.rs::a_full_pull_answers_before_the_replaced_tree_is_removed
  - tests/cli_pull_memory.rs::the_next_pull_removes_a_replaced_tree_the_background_left
  - src/use_cases/dump_config.rs::cleanup_orphan_dirs_removes_a_fresh_superseded_backup
  - src/use_cases/dump_config.rs::cleanup_orphan_dirs_removes_the_metadata_of_a_removed_superseded_backup
  - src/use_cases/dump_config.rs::cleanup_orphan_dirs_returns_the_backup_when_the_target_is_gone
  - src/use_cases/dump_config.rs::a_failed_dump_after_a_killed_replacement_leaves_the_returned_directory
  - src/use_cases/staged_publication.rs::background_removal_outside_the_runner_removes_the_previous_tree_in_place
  - src/use_cases/staged_publication.rs::a_replaced_directory_link_does_not_change_its_referent
  - src/use_cases/staged_publication.rs::an_ignore_link_in_a_replaced_directory_does_not_change_its_referent
  - src/support/fs.rs::a_swap_leaves_a_superseded_backup_that_only_the_marked_removal_takes
  - src/support/fs.rs::a_failed_stage_rename_restores_the_whole_previous_directory
  - src/support/fs.rs::a_locked_child_reports_the_failed_target_rename_and_leaves_both_trees
  - src/support/fs.rs::a_backup_metadata_collision_leaves_the_old_and_staged_trees
  - src/use_cases/dump_config.rs::an_interruption_after_the_first_rename_leaves_a_recoverable_tree
  - src/use_cases/dump_config.rs::an_interrupted_link_replacement_waits_for_the_original_lock_and_restores_the_link
  - src/use_cases/dump_config.rs::a_backup_marker_left_before_the_first_rename_is_removed
  - tests/architecture_guardrails.rs::a_full_pull_records_the_staged_tree_it_publishes
  - src/platform/backup_removal.rs::a_process_that_is_not_the_runner_does_not_spawn_the_removal
---

# Лишняя копия полной выгрузки удаляется в фоне

`pull` со ступенчатой публикацией (`pull --force` и выгрузка EDT) отвечает, не дожидаясь
удаления прежнего каталога набора или совпавшей с ним выгрузки. При замене в фон уходит
только удаление после успешной подмены. Пока подмена не закончена, резервная копия
может быть единственной копией каталога. После сбоя или прерывания раннер возвращает её на место. Отмена до подмены ведёт себя как
прежде. Метаданные резерва создаются до первого переименования. Если процесс прервётся
после переноса цели в резерв, следующая команда сможет его опознать и восстановить.
Если каталог ещё не был перенесён, уборка удалит оставшиеся метаданные. Для корня
набора, заданного ссылкой, восстановление сверяет имя пути и прежнюю цель ссылки,
берёт замок прежней цели без ожидания и возвращает саму ссылку. Команда просит
повторить запуск, чтобы заново разрешить восстановленную цель.

При [подтверждённом совпадении](full-pull-records-the-published-tree.md) каталог набора
остаётся на месте. До переноса временной выгрузки в свободное имя `.dump-backup-<прогон>`
раннер пишет в неё `.gitignore` с отметкой `superseded`. Даже при прерывании эту копию
нельзя восстановить вместо цели. Если имя каталога или его метаданных занято либо
перенос не удался, раннер убирает свою стадию на месте. При успешном переносе
фоновая уборка запускается после записи памяти. Если принадлежность стадии не подтверждена,
раннер оставляет её на месте и предупреждает. Оставшуюся после переноса одиночную опись
стадии следующий вызов убирает только в каталоге стадий после сверки цели, типа и запуска.

После подмены резервная копия `.dump-backup-<прогон>` помечена `superseded`. Перед
возвратом команды раннер записывает эти метаданные комментарием в `.gitignore` внутри
резерва и удаляет соседний служебный файл. Соседняя запись по-прежнему имеет приоритет,
если она существует, в том числе для восстановления незавершённой замены. Правило
`.gitignore` действует до удаления всего содержимого резерва и уходит последним.
Если прерывание застанет уже опустевший каталог после удаления маркера, каталог
может остаться на диске. Резерв удаляет отделённый процесс раннера —
скрытая подкоманда `remove-backup` с пониженным приоритетом, запущенная так же, как служба
стенда, но без журнала: его отказ виден по оставшейся копии. Процесс переживает ответ
команды. Подкоманда удаляет только помеченную резервную копию раннера рядом с её целью. Если
процесс не запустился, каталог удаляется на месте до ответа. Резерв-ссылка удаляется на
месте без записи в её цель. Если скрытие завершённого резерва не удалось, раннер
убирает его синхронно и предупреждает при неполной уборке. Раннер заменяет сам файл
`.gitignore`, поэтому символическая или жёсткая ссылка на его месте не меняет другой файл.

Не успевший или упавший процесс ничего не ломает: помеченную копию и её оставшиеся
метаданные уборка остатков следующего `pull` той же цели удаляет в любом возрасте, под
замком цели; не удалось — предупреждение в журнале, а не отказ выгрузки. Если фон ещё
работает, следующий `pull` удаляет копию сам, одновременно с ним, и ждёт этого удаления.
Команды, которые копию не трогают, фонового удаления не ждут.

Фон запускается из самого исполняемого файла раннера, без копии. На Windows после
`pull --force` файл `v8-runner.exe` занят им несколько десятков секунд, и заменить или
обновить раннер в это время нельзя.

Защита от возврата (#692). Удаление прежнего дерева конкурировало с Git за ввод-вывод.
`staged_publication` владеет скрытием и удалением резерва, а `publish_full_dump`
запускает удаление после обновления памяти. Страж порядка проверяет эту границу.

Защита от возврата (#775). Git мог выбрать соседний служебный файл как неотслеживаемый,
а уборка удалить его до индексации. `support::fs` владеет переносом метаданных под
правило игнорирования и удалением самого правила после содержимого. Linux-тест
запускает уборку из clean-фильтра Git после отбора кандидатов в индекс, проверяет
`git add -A` и состав индекса.
