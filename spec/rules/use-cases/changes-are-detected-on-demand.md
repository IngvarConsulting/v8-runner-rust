---
id: INV.USE-CASES.CHANGES-ARE-DETECTED-ON-DEMAND
check:
  - src/change_detection/analyzer.rs::cancellation_during_recoverable_storage_read_is_not_fallback
  - src/use_cases/build_project.rs::cancellation_after_edt_export_keeps_completed_work_in_the_response
  - src/use_cases/build_project.rs::a_completed_full_step_records_hashes_after_deferred_cancellation
  - src/use_cases/build_project.rs::changed_extension_only_loads_extension_and_preserves_other_storage
  - src/use_cases/build_project.rs::source_set_build_analyzes_and_loads_only_requested_source_set
  - src/change_detection/source_sets.rs::analysis_state_lies_under_the_local_path_and_the_cache_under_the_work_path
  - src/change_detection/scanner.rs::every_selected_file_is_hashed_regardless_of_mtime
  - src/change_detection/scanner.rs::a_restored_copy_with_an_old_mtime_is_hashed
  - src/change_detection/scanner.rs::changed_bytes_with_the_exact_remembered_old_mtime_are_hashed
  - src/change_detection/scanner.rs::a_file_is_hashed_as_git_hashes_it_without_filters
  - src/change_detection/analyzer.rs::changed_bytes_with_the_exact_remembered_old_mtime_are_a_change
  - src/change_detection/analyzer.rs::interrupted_analysis_keeps_memory_and_never_falls_back
  - src/change_detection/scanner.rs::partial_reads_fail_without_a_hash_and_cancel_before_the_next_read
  - src/change_detection/scanner.rs::an_interrupted_scan_returns_no_partial_snapshot
  - src/change_detection/scanner.rs::hashing_streams_files_larger_than_its_working_buffer
  - src/change_detection/scanner.rs::a_parallel_read_gives_the_snapshot_of_a_sequential_one
  - src/change_detection/scanner.rs::listing_stays_complete_when_worker_start_fails
  - src/change_detection/scanner.rs::hashing_stays_complete_when_worker_start_fails
  - src/change_detection/scanner.rs::a_failed_read_stops_the_other_workers_without_a_snapshot
  - src/change_detection/scanner.rs::a_cancellation_stops_the_workers_without_a_snapshot
  - src/change_detection/scanner.rs::the_earliest_failing_file_is_reported_whichever_fails_first
  - src/change_detection/analyzer.rs::a_module_restored_with_an_old_mtime_is_a_change
  - src/change_detection/analyzer.rs::a_file_rewritten_with_the_same_content_is_not_a_change
  - src/change_detection/source_sets.rs::an_ad_hoc_base_is_remembered_by_its_address_and_empty_sources_skip
  - src/change_detection/scanner.rs::service_and_generated_paths_are_never_scanned
  - src/use_cases/source_changes.rs::disk_names_an_edit_an_addition_a_removal_and_a_rename
  - src/use_cases/source_changes.rs::an_edit_of_the_same_size_and_time_is_detected
  - src/use_cases/source_changes.rs::a_line_ending_only_edit_is_a_change
  - src/use_cases/source_changes.rs::assume_unchanged_and_skip_worktree_files_are_read_directly
  - tests/cli_infobase_cross_platform.rs::a_root_designers_push_skips_project_files_and_old_rows_but_keeps_dump_resources
  - tests/architecture_guardrails.rs::change_detection_has_no_background_watcher
  - tests/architecture_guardrails.rs::change_detection_never_reads_the_executor_choice
---

# Изменения ищет та команда, которой нужен ответ

Команда получает [версию проекта](source-analysis-uses-confirmed-history.md) либо читает
исходники с диска. Фонового наблюдателя у раннера нет. [Git не определяет состав](git-does-not-select-sources.md).
При непрерывном наблюдении после [полной выгрузки](full-pull-avoids-a-tree-scan.md)
память ИБ хранит идентификатор каталога и позицию. Изменением считается касание пути,
даже при возврате прежних байтов. При потере наблюдения обычный `push` останавливается.
В остальных случаях память ИБ хранит RawBlob каждого файла. Это SHA-1 от ASCII-префикса `blob `, десятичной
длины, нулевого байта и содержимого файла. Изменением считается добавление, удаление
или отличие хеша, включая изменение окончаний строк. При первом сравнении существующие
файлы считаются добавленными, пустой набор пропускается.

Непустая память GitBlob несовместима. Нужна полная загрузка только затронутого набора.
Проверки владельца, поколения и применения сохраняются. Автоматически включать `--force`
запрещено. Защищённый частичный сценарий останавливается до записи. После успешного
полного обмена без наблюдения память хранит RawBlob.

При самостоятельном чтении выбранный файл хешируется по фактическим байтам.
Для status и push при работе с индексом проекта действует исключение
[повторного использования хеша](a-file-hash-can-be-reused-with-trusted-metadata.md). Хеширование идёт потоком с ограниченным рабочим
буфером без ограничения размера файла. Набор с достаточным числом файлов читается в несколько
потоков; снимок и решение от числа потоков и порядка их завершения не зависят, записи снимка
идут в порядке обхода. В базу из EDT поступает подготовленная копия.

Отказ ОС создать поток не прерывает сканирование. `scanner` завершает обход и хеширование
уже запущенными потоками или последовательно, если ни один не запустился. Проверки
с отказом старта сравнивают полный результат с ожидаемым.

Ответ `status` и `push` называет путь каждого разобранного набора
(`CTR.WIRE.STATUS-DATA`, `CTR.WIRE.PUSH-DATA`).

Для иерархической конфигурации или расширения DESIGNER с набором в корне проекта
из файлов верхнего уровня исходником считается только `Configuration.xml`.
Вложенные ресурсы отбираются по прежним правилам обхода. Переданный состав проверяется
по тем же правилам. Старые записи соседних файлов игнорируются при сравнении
после проверки привязки памяти, поэтому переход не создаёт событий удаления.
Служебные каталоги .git и .build верхнего уровня также исключаются под другим
регистром, если файловая система подтверждает, что имена открывают тот же каталог.
Отдельные каталоги на регистрозависимом томе остаются в наборе.
Превью память не пишет. Физическая инвентаризация, которой `pull` определяет,
что платформа переписала, сохраняет прежний охват.

Анализ решения перед загрузкой замечает отмену между файлами и до и после чтения
очередного блока. Это кооперативная проверка, не гарантия срока прерывания блокирующего
чтения. Прерванный анализ не отдаёт частичный
снимок, не пишет память и не превращается в запасную полную загрузку или чтение файлов.
Признак отмены спрашивает поток, начавший анализ; отмена
останавливает потоки между файлами и между блоками, ошибка чтения — потоки на более поздних
файлах, и сообщается самый ранний по обходу отказавший файл. Отмену команды оформляет её существующий владелец
(`INV.WIRE.A-CANCELLATION-ANSWERS-AS-A-CANCELLATION`). После завершённого успешного шага или
публикации память результата записывается и при отложенной отмене.

Служебные и
порождённые каталоги пропускаются только внутри набора; корень набора сканируется всегда
(`INV.USE-CASES.A-SELECTED-ROOT-IS-SCANNED-WHATEVER-ITS-NAME`). Анализ отвечает только на вопрос, что делать, — выбора исполнителя
он не касается.
