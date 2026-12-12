# Implementation Plan — Обмен без лишних обходов исходников

**Branch** `codex/003-sync-cost` · **Date** 2026-12-12 · **Spec** [Спецификация](spec.md)

## Summary

Сначала защитить работу человека при переносе выгрузки. Использовать тот же фактический
состав переноса для памяти. Отдельно измерить перенос затрат Git на следующую команду.
Для поиска локальных изменений ввести необязательные сведения от Unica и проверяемый
кеш файлов. По решению владельца `losses.count` остаётся точным.

## Technical Context

Rust 2021, минимальная версия из `Cargo.toml` 1.100.1. Один бинарник, CLI и MCP.
Внешние исполнители — Конфигуратор, агент и ibcmd. Состояние пары хранится в существующей
памяти набора. Git-хеши и хеши байтов несовместимы. Требуются проверки на Windows и Unix,
на малом наборе и на копиях крупных конфигураций. [Исследование](research.md)
и [методика замеров](quickstart.md) разделяют стоимость ввода-вывода и работы платформы.

## Constitution Check

До проектирования проверены [конституция](../../.specify/memory/constitution.md),
[процесс](../../.specify/memory/development.md#spec-kit), [реестр](../../spec/rules/README.md),
[модули](../../.specify/memory/arc42/05-building-block-view.md) и [выполнение](../../.specify/memory/arc42/06-runtime-view.md).
Класс — изменение гарантий и публичного контракта. Пять решений одобрены владельцем
12.12.2026. Первый этап охватывает US1, US2 и точный отчёт US4. Перенос обновления индекса, кеш
и интеграция Unica остаются за его пределами.

| История | Согласованный разрыв | Связанная задача | Где проверять |
|---|---|---|---|
| US1 | [Защита затронутых путей](../../spec/rules/use-cases/a-pull-protects-the-paths-it-changes.md) | [#170](https://github.com/IngvarConsulting/v8-runner-rust/issues/170) | `tests/cli_dump.rs`, `tests/cli_live_agent.rs`, `tests/cli_push_generation.rs` |
| US2 | [Учёт переноса](../../spec/rules/use-cases/an-incremental-pull-accounts-for-transfers.md) | [#694](https://github.com/IngvarConsulting/v8-runner-rust/issues/694) | `tests/cli_pull_memory.rs`, `tests/cli_dump_agent.rs` |
| US3 | [Индекс Git](../../spec/rules/use-cases/a-full-pull-can-defer-git-refresh.md) | [#692](https://github.com/IngvarConsulting/v8-runner-rust/issues/692) | `tests/cli_pull_memory.rs`, `src/use_cases/source_changes.rs`, `tests/architecture_guardrails.rs` |
| US4 | [Ограничение отчёта](../../spec/rules/use-cases/pull-stops-counting-losses-when-decided.md) | [#233](https://github.com/IngvarConsulting/v8-runner-rust/issues/233) | `tests/cli_dump.rs`, `tests/cli_pull_all.rs` |
| US5 | [История Unica](../../spec/rules/use-cases/source-analysis-uses-confirmed-history.md) | [#571](https://github.com/IngvarConsulting/v8-runner-rust/issues/571) | [Unica #3671](https://github.com/IngvarConsulting/unica/issues/3671), `tests/cli_status.rs` |
| US5 | [Кеш файлов](../../spec/rules/use-cases/a-file-hash-can-be-reused-with-trusted-metadata.md) | [#571](https://github.com/IngvarConsulting/v8-runner-rust/issues/571) | [#447](https://github.com/IngvarConsulting/v8-runner-rust/issues/447), `src/change_detection/scanner.rs` |

Задачи обозначают область работы. В #170 исходно достаточно обнаружить позднюю правку,
US1 требует её сохранить. Для US4 #233 — общий план обмена без отдельного критерия
ограниченного подсчёта. #571 охватывает стоимость анализа, поставщик истории ведётся
в отдельной задаче Unica в вехе v0.19. Для каждого разрыва точная приёмка задана в
[спецификации](spec.md). Действующие проверки остаются у проверяемых обязательств.

После проектирования сверены исключения. Вопросы перед реализацией перечислены в
[контрактах](contracts/interfaces.md). До их решения действуют текущие схемы и
границы режимов. Для каждого этапа нужны независимый поиск, разбор скептиком,
тестировщик и свежее ревью. Для Rust обязательны также отдельный эксперт и проверка
архитектуры по [AGENTS.md](../../AGENTS.md). Реализацию принимать по историям.

## Project Structure

### Documentation

[Сценарии](spec.md), [состояние](data-model.md), [границы интеграции](contracts/interfaces.md),
[замеры](quickstart.md) и [этапы](tasks.md). После изменений обновлять текущие описания
в `docs/CAPABILITIES.md`, `docs/DEEP_DIVE.md`, справке `docs/site/`, `SKILL/SKILL.md` и arc42.
Публичные схемы порождать из кода. Текущие примеры и схемы не менять до реализации.

### Source Code

- **US1.** В `src/use_cases/dump_config/coordinator.rs` и `agent.rs` сохранить ранний
  пропуск только для достоверного состояния. В `landing.rs` до наложения собрать
  фактические назначения и удаления. Через `destruction_guard.rs`, `source_changes.rs`
  и `src/platform/git.rs` проверить все эти пути и препятствия
  на пути к ним. Учесть предков, ссылки, коллизии регистра, новые и игнорируемые файлы.
  При подмене цели остановиться. В `src/use_cases/dump_config/overlay.rs` сохранить правку,
  сделанную между сверкой и удалением или заменой. Перемещать старые файлы в резерв
  в `localPath`. Если нужен резерв, его том должен совпасть с томом набора до первого
  перемещения. Использовать существующий `LocalDir`. Сверять индекс подмодуля
  при переносе, сохранив пофайловое сравнение при отправке. В Unix называть каталог для ручной очистки, в Windows очищать
  резерв только после сверки с заблокированной записью.
  Одна предварительная сверка не защищает от редактора.
- **US2.** В `src/use_cases/dump_config.rs` и `src/change_detection/analyzer.rs` принимать
  подтверждённые пути из US1. Нормализовать содержимое для логического пути с учётом
  индекса и атрибутов. Сверять тождество и время изменения записи файла по обе стороны
  чтения Git и проверки байтов. Для оригинала сравнивать с индексом до переноса,
  для опубликованного файла проверять байты стадии до последней сверки метаданных. Сохранить проверку поколения в `src/use_cases/exchange_guard.rs`.
  Неизвестные удаления исключают подтверждение полного результата и быстрый пропуск
  до восстановления. Сохранить проверки режима и прогноз ibcmd.
- **US3.** Сравнить существующий путь `src/use_cases/source_changes.rs` с вычислением
  эквивалентных Git-хешей до публикации. Проверить пользовательские фильтры, CRLF,
  изменения после подмены и отказ Git. Не считать сокращение времени одной команды
  выигрышем, если суммарное время выросло.
- **US4.** В `src/use_cases/destruction_guard.rs` при обходе без Git хранить первые
  20 имён, считать все потери. Ранняя остановка для превью отложена.
  Проверить потребителей `src/domain/dump.rs` и общие вызовы `convert`.
- **US5.** В `src/use_cases/source_changes.rs` выбрать применимый источник. Сравнение
  в `src/change_detection/analyzer.rs` остаётся общим для всех источников.
  В `src/change_detection/scanner.rs` и `hash_storage.rs` проверять признаки файлов
  и совместимость сохранённого состояния. В `src/use_cases/status.rs` отделить общее
  наблюдение от сравнения с каждой базой. Работа без Unica обязательна.

## Complexity Tracking

Сохраняются один владелец сравнения и один реестр правил. Отдельный фоновый наблюдатель
в раннере не требуется. При разрыве доверия к истории предпочтительна более дорогая
автономная проверка. На ревью подтвердить, что полный обход не вернулся под другим
именем в предварительную проверку, формирование ответа или сохранение памяти.
