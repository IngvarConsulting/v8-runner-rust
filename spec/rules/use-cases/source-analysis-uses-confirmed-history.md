---
id: INV.USE-CASES.SOURCE-ANALYSIS-USES-CONFIRMED-HISTORY
check:
  - tests/cli_source_history.rs::project_history_empty_interval_cannot_hide_a_disk_edit
  - tests/cli_source_history.rs::project_history_keeps_git_detection_and_ignore_refusals
  - tests/cli_source_history.rs::confirmed_history_reuses_unchanged_files_and_preserves_unpushed_edits
  - tests/cli_source_history.rs::push_confirms_the_infobase_only_after_a_successful_import
  - tests/cli_source_history.rs::history_does_not_replace_git_or_hide_its_refusals
  - tests/cli_source_history.rs::moving_and_removing_a_directory_replaces_its_whole_subtree
  - src/change_detection/project_index.rs::new_epoch_and_missing_numbers_force_a_walk
---

# Анализ исходников использует подтверждённую историю рабочей области

При наличии модели Unica раннер может пропустить поиск по дереву только для подтверждённого
интервала от состояния конкретной пары «набор — база» до названной ревизии той же рабочей
копии и набора. История включает добавления, изменения, удаления и внешние правки.
Совпадение `workspace_epoch` само по себе полноту не доказывает.

Без модели, при пропуске событий, неподходящей привязке или неизвестной ревизии действует
[самостоятельная проверка](changes-are-detected-on-demand.md) через пригодный Git,
иначе через файловую систему. Нельзя сравнивать несовместимые хеши. Ревизия не заменяет
поколение базы. Чтение истории не подтверждает обмен. Нельзя сдвинуть позицию за пределы
успешно обработанных изменений или потерять неотправленную правку.

В [канале истории](../wire/source-history.md) раннер принимает позицию от доверенного
поставщика до проверки дерева. Повтор по событиям доступен файловому анализу DESIGNER с привязкой к ИБ.
В режиме `=project` положение в истории общее для совместимого набора рабочей копии.
Оно не освобождает от независимой сверки. Файловый анализ перечисляет дерево,
может переиспользовать только хеши с надёжными признаками и сравнивает их
с памятью выбранной базы.
Готовый Git сохраняет проверку игнорирования и свой способ определения изменений.
Пустой подтверждённый интервал сохраняет неотправленные изменения. Превью
оставляет прежнюю позицию. Позиция и файлы индекса записываются одной транзакцией.
Поддержка поставщика описана в
[Unica #3671](https://github.com/IngvarConsulting/unica/issues/3671).

**Проверка сценария.** Сравните план с полным анализом для двух баз на одной копии при полной и потерянной истории. Проверьте внешнюю правку, пропущенное удаление, смену корня и перезапуск.
