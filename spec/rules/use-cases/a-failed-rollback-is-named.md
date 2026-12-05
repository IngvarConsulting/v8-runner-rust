---
id: INV.USE-CASES.A-FAILED-ROLLBACK-IS-NAMED
check:
  - src/support/fs.rs::publish_file_atomically_reports_when_publish_and_rollback_both_fail
  - src/support/fs.rs::replace_file_rollback_failure_is_typed_as_uncertain
  - src/support/fs.rs::a_failed_first_directory_sync_restores_the_stage
---

# Неудачный откат называет себя

Если вернуть прежнюю цель не удалось, ошибка несёт контекст отката: человек должен узнать, что цель требует ручной проверки, из ответа, а не из журнала.

При первой публикации каталога `swap_dir_with_recheck` сохраняет метку staging до успешной
синхронизации. Проверка с отказом синхронизации после переименования требует вернуть каталог
в staging вместе с меткой.
