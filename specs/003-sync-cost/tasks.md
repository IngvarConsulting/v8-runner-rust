# Tasks — Обмен без лишних обходов исходников

**Input** [План](plan.md) и [спецификация](spec.md) · [Процесс](../../.specify/memory/development.md#spec-kit)

## Phase 1 — Setup

- [x] T001 Описать пять решений и SC-001–006 в `specs/003-sync-cost/spec.md`, проверить требования в `checklists/requirements.md`.
- [x] T002 Сопоставить открытые задачи и правила в `specs/003-sync-cost/plan.md`, отделить разрывы от действующих проверок в `spec/rules/use-cases/`.
- [x] T003 Зафиксировать зависимость от [Unica #3671](https://github.com/IngvarConsulting/unica/issues/3671) и границы контракта в `specs/003-sync-cost/contracts/interfaces.md`.

## Phase 2 — Foundational

- [ ] T004 Получить контрольные замеры по `specs/003-sync-cost/quickstart.md` до правок. Различать обход дерева, перечисление стадии, чтение файлов и запросы Git в `scripts/bench/bench.py`.
- [ ] T005 Для каждой истории сверить актуальные правила и проверки с `plan.md`. До кода провести независимый разбор плана скептиком и согласовать оставшиеся решения из `contracts/interfaces.md` по мере необходимости.

## Phase 3 — User Story 1 (Priority: P1)

- [x] T006 [US1] В `tests/cli_pull_memory.rs` воспроизвести SC-001 во время выгрузки. В `src/use_cases/dump_config/overlay.rs` внести правку между подготовкой и публикацией отдельно перед заменой и удалением. Проверить изменение А, запись Б и удаление А.
- [x] T007 [US1] В `src/use_cases/dump_config/landing.rs` до первого удаления получить общий состав назначений. В `src/use_cases/destruction_guard.rs` и `src/use_cases/source_changes.rs` проверить конфликты, игнорируемые файлы, регистр, ссылки и предков.
- [x] T008 [US1] В `src/use_cases/dump_config/coordinator.rs` и `src/use_cases/dump_config/agent.rs` применить новую границу только к обычному переносу. Сохранить позднюю правку при удалении в `src/use_cases/dump_config/landing.rs` и замене в `src/use_cases/dump_config/overlay.rs`. Обеспечить восстановление при частичном сбое.
- [ ] T009 [US1] Повторить SC-001 для трёх исполнителей. В `tests/cli_dump.rs`, `tests/cli_live_agent.rs` и `tests/cli_push_generation.rs` разделить проверки старого раннего отказа и сохранности данных. Сохранить отдельные проверки прямой записи и полной замены.

## Phase 4 — User Story 2 (Priority: P1)

- [x] T010 [US2] Добавить в `tests/cli_pull_memory.rs` проверку числа перечней при изменении модуля, при удалении и полном результате. Проверить одинаковое время записи у правки человека и файла платформы.
- [x] T011 [US2] Передать из `src/use_cases/dump_config/landing.rs` в `src/change_detection/analyzer.rs` только успешно перенесённые и удалённые пути. В `src/use_cases/dump_config.rs` прекратить поиск режима на старом файле.
- [ ] T012 [US2] В `src/use_cases/exchange_guard.rs` исключить ложный пропуск при неизвестных удалениях. В `tests/cli_push_generation.rs` проверить повтор после повреждения описи, смену поколения и отмену.
- [x] T013 [US2] Выполнить SC-002 в `tests/cli_dump_agent.rs` и `tests/cli_pull_memory.rs`, включая `a_push_after_a_pull_by_changes_loads_nothing` и `a_file_removed_by_a_pull_by_changes_is_forgotten`.

## Phase 5 — User Story 3 (Priority: P2)

- [ ] T014 [US3] Расширить проверки `src/use_cases/source_changes.rs` и `tests/cli_pull_memory.rs` для Git-фильтров, CRLF, индексированных и поздних правок. Отдельно проверить совместимость внешней публикации в `tests/cli_external_full_pull.rs`.
- [ ] T015 [US3] В `src/use_cases/source_changes.rs` и `src/change_detection/analyzer.rs` проверить эквивалентность снимка до публикации. Отделить сохранение снимка от обновления индекса.
- [ ] T016 [US3] Выполнить SC-003 и `tests/architecture_guardrails.rs::a_full_pull_records_the_staged_tree_it_publishes`. В `references/1c/confirmed-runtime-measurements.md` отразить затраты всего цикла и следующего вызова Git.

## Phase 6 — User Story 4 (Priority: P2)

- [x] T017 [US4] По решению владельца сохранить точный `losses.count` и совместимость CLI и MCP. Раннюю остановку и изменение формы ответа отложить.
- [ ] T018 [US4] В `tests/cli_dump.rs` и `tests/cli_pull_all.rs` зафиксировать границы SC-004, счётчик просмотренных путей и отсутствие записи при отказе.
- [x] T019 [US4] Сбор примеров без Git ограничен в `src/use_cases/destruction_guard.rs`. Проверить `tests/cli_convert.rs` и `tests/cli_dump.rs::a_pull_answer_does_not_grow_with_the_losses` на Unix. Схема потерь сохраняется.

## Phase 7 — User Story 5 (Priority: P1)

- [ ] T020 [P] [US5] В `src/change_detection/scanner.rs` проверить счётчиком чтений попадание в кеш, подмену файла, старое время, грубую точность и отсутствие надёжного времени изменения записи.
- [ ] T021 [P] [US5] В `tests/cli_status.rs` задать независимые состояния баз, полную и неполную историю, потерю событий, новую правку и отсутствие модели.
- [ ] T022 [US5] В `src/change_detection/hash_storage.rs` и `src/change_detection/scanner.rs` реализовать проверку метаданных. Старые записи без надёжных признаков перепроверять чтением.
- [ ] T023 [US5] По [Unica #3671](https://github.com/IngvarConsulting/unica/issues/3671) согласовать передачу и совместимость в `specs/003-sync-cost/contracts/interfaces.md`. В `src/use_cases/source_changes.rs` и `src/change_detection/analyzer.rs` выбирать достоверную историю, Git либо файловую систему.
- [ ] T024 [US5] Выполнить SC-005 через `tests/cli_status.rs` и `src/use_cases/source_changes.rs`. Сравнить планы и объём чтения для всех источников на одних данных, включая Unica и Designer. Проверить ноль загрузок при изменении только метаданных и сохранение ревизии при отказе и отмене.

## Final Phase — Polish & Cross-Cutting Concerns

- [ ] T025 Выполнить SC-006 по `specs/003-sync-cost/quickstart.md`. Записать результаты и превышения в `references/1c/confirmed-runtime-measurements.md`.
- [x] T026 Для каждой поставляемой истории заменить её `gap` в `spec/rules/` именами реальных тестов, обновить справку, `SKILL/SKILL.md` и затронутые разделы `.specify/memory/arc42/`. Прогнать `cargo test --locked --test arch_rules` и проверки изменённых контрактов.
- [x] T027 Провести независимое тестирование, свежее ревью, отдельное Rust-ревью и проверку codebase-design по `AGENTS.md`. Сверить фактический diff с `spec.md`, `plan.md` и каждым критерием, устранить замечания.

## Приёмка первого этапа

Отметки T026 и T027 относятся к первому этапу. Для T009 сценарий с посторонней правкой и следующим `push` проверен на трёх
имитаторах. Конфликт во время выгрузки воспроизведён на имитаторе Конфигуратора,
гонки при публикации проверены в общем коде переноса. Для T012 повтор при
повреждении описи проверен в `tests/cli_pull_memory.rs` с доступной и недоступной
записью отметки. Для T018 границы и сохранность исходников проверены в CLI,
отмена подсчёта — в `src/use_cases/destruction_guard.rs`.

- [x] T028 Проверить сохранность резерва `localPath` после очистки `workPath`, условие одного тома, локальное удаление и конфликт по пути из стадии в `overlay.rs`.
- [x] T029 Проверить смену файла при вычислении Git ID в `analyzer.rs` и сверку с индексом подмодуля в `source_changes.rs`.
- [x] T030 Проверить в `cli_pull_memory.rs` запись во время выгрузки, равенство времени, отказ без изменения памяти и повтор при недоступности отметки удалений.
- [x] T031 Сверить остановку `pull --all` на конфликте назначения, успешный обход при посторонней правке, контракт CLI и MCP, полный прогон и ревью первого этапа.

## Dependencies & Execution Order

T004–T005 предшествуют реализации. Для первого этапа контрольные замеры T004
на стендах ещё не получены. Счётчики перечней на имитаторе не закрывают T004
и T025. US2 использует список переноса US1.
US5 можно начать с T020 и T021 независимо от US1. T022 не ждёт поставки Unica.
Интеграционная приёмка T024 требует поддержки поставщика. US3 и US4 независимы
по результату, но изменения общих файлов координируются. T025–T027 повторяются для
каждого поставляемого этапа.

## Implementation Strategy

Первый самостоятельный результат — SC-001, сохранение правок. Затем проверить стоимость
учёта переноса. Для каждого изменения принимать вместе результат и стоимость. Не закрывать
разрыв по одной зелёной проверке структуры документов.
