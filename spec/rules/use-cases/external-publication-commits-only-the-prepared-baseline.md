---
id: INV.USE-CASES.EXTERNAL-PUBLICATION-COMMITS-ONLY-THE-PREPARED-BASELINE
check:
  - tests/cli_external_full_pull.rs::rejecting_the_selected_executor_starts_no_platform_and_preserves_baseline
  - tests/cli_external_full_pull.rs::accepting_a_merge_baseline_preserves_outgoing_changes_and_refuses_a_moved_base
  - tests/cli_external_full_pull.rs::a_named_cluster_snapshot_uses_designer_and_leaves_published_memory_alone
  - tests/cli_external_full_pull.rs::a_cluster_merge_baseline_is_refused_before_source_resolution_or_platform
  - tests/cli_external_full_pull.rs::a_pruned_accepted_merge_is_confirmed_without_rewriting_its_memory
  - tests/cli_external_full_pull.rs::a_merge_receipt_in_the_old_temp_location_is_ignored
  - tests/cli_external_full_pull.rs::a_pruned_unaccepted_merge_requires_a_new_fetch_before_platform
  - tests/cli_external_full_pull.rs::rejecting_the_ready_tree_keeps_every_baseline_and_the_existing_sources
  - tests/cli_external_full_pull.rs::accepted_external_full_pull_remembers_the_original_source_for_the_next_push
  - tests/cli_external_full_pull.rs::eof_after_the_callers_publication_keeps_its_fact_and_does_not_fabricate_memory
  - tests/cli_external_full_pull.rs::an_edit_after_publication_is_not_absorbed_into_the_prepared_baseline
  - tests/cli_external_full_pull.rs::the_workspace_lock_is_held_while_waiting_for_both_caller_decisions
  - tests/cli_external_full_pull.rs::a_memory_write_failure_keeps_the_published_sources_and_names_the_unsaved_baseline
---

# Внешняя публикация подтверждает подготовленную память итогового набора

При внешней публикации полной XML-выгрузки вызывающий владеет временным
деревом и заменой цели; раннер владеет памятью синхронизации. Выгрузка сохраняет
тождество итогового набора и базы. Хеши, поколение и копия файла версий
подготавливаются до передачи дерева вызывающему и фиксируются после
подтверждения состоявшейся публикации. Опись в передаваемом дереве не остаётся: она уходит
в копию раннера, а файл описи, оставшийся в прежнем каталоге набора, переходит в дерево как
был. До подтверждения прежняя память
сохраняется, в том числе при отказе, отмене или неизвестном исходе публикации.

После подтверждения локальное завершение памяти доводится до результата
с удержанием блокировок; поздняя отмена не выдаётся за несостоявшуюся
публикацию. Оно использует подготовленные данные: последующие правки
опубликованных файлов остаются изменениями. Ошибка подготовки или записи
памяти сохраняет правдивый исход публикации и называет несохранённую память.


Снимок для рабочего слияния предоставляет отдельный путь подтверждения.
Подготовка сохраняет квитанцию с хешами исходного XML-снимка и опись
в закрытом каталоге `workPath/working-merge-<uuid>/`. Проверка и принятие
ищут подготовленную квитанцию только там.
До принятия файлы исходников и активная память обмена
сохраняются. Подготовка возможна для объявленной файловой ИБ в формате Designer.
Исполнитель должен подтвердить одно поколение рабочей конфигурации до и после
выгрузки. При отсутствии подтверждения вызывающий получает только дерево.

Проверка и принятие сверяют привязку к выбранной базе и набору
исходников. Под замками раннер спрашивает поколение тем же исполнителем.
При совпадении принятие записывает хеши выгруженного дерева, опись и
поколение. В рабочем каталоге остаётся результат выборочного слияния.
Незавершённая запись памяти блокирует следующую отправку. Успешное
принятие сохраняет исходное поколение и привязку в текущей записи журнала.
Проверка или повтор принятия подтверждает `accepted` после новой сверки тем
же инструментом, пока эта запись актуальна, даже после уборки временной
квитанции. Повтор сохраняет байты активной памяти. Просроченная или убранная
квитанция, которую ещё не приняли, даёт `invalid_argument` до платформы
и требует новый снимок.

Для просмотра именованной кластерной ИБ с прямым `Srvr/Ref` раннер
использует пакетный Конфигуратор и отдаёт дерево без квитанции слияния.
Блокировка конфигурации принадлежит процессу платформы и действует во время
выгрузки. Подтверждение baseline доступно на объявленной файловой ИБ.
Раннер сохраняет сеансы уже подключённых агентов, исходники, настройки
проекта и активную память обмена при выгрузке для просмотра.
Первый `push` с изменениями использует частичную загрузку после положительной
сверки поколения. Потеря ответа о поколении, расхождение и переход к полной
загрузке отклоняются до загрузки.
