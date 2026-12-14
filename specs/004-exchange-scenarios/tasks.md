# Tasks — Обмен

**Input** [План](plan.md) и [спецификация](spec.md). [Маршрут](../../.specify/memory/development.md#spec-kit)

## Phase 1 — Setup

- [x] T001 Сверить spec.md с поручением и проверить checklists/requirements.md.

## Phase 2 — Foundational

- [x] T002 Сопоставить правила и точки входа в plan.md и research.md. Разобрать со скептиком сохранность снимка и пределы эксперимента.

## Phase 3 — User Story 1 (Priority: P1)

**Goal** Пользователь выбирает подходящий маршрут.
**Independent Test** Найти сценарий из docs/site/usecases.html и его результат в справке команды.

- [x] T003 [US1] Сверить research.md с опубликованными каталогами и списком 20 операций.
- [x] T004 [US1] Добавить недостающие маршруты в docs/site/usecases.html и переходы из cli-pull.html и cli-push.html.
- [x] T005 [US1] Проверить SC-001, ссылки, индекс, docs/site/check_target_content.py и docs/site/test_cli_reference.py.

## Phase 4 — User Story 2 (Priority: P1)

**Goal** Выбор пользователя сохраняется при изменениях и обрыве.
**Independent Test** Проследить три дерева и решение пользователя через data-model.md и contracts/exchange.md.

- [x] T006 [US2] Описать владельцев, условия повторов и критерии в contracts/exchange.md. Получить согласование до изменения границ.
- [x] T007 [US2] Проверить SC-002 и SC-003 на синтетике в scripts/bench/test_exchange.py с отказами и оставленной правкой.

## Phase 5 — User Story 3 (Priority: P1)

**Goal** Получить сравнимое время для одной правки.
**Independent Test** Контроль результата и следующего плана на БСП.

- [x] T008 [US3] После согласования реализовать модель в scripts/bench/exchange.py, описать границы в scripts/bench/README.md и quickstart.md.
- [x] T009 [US3] После малых проверок измерить SC-004 только на изолированной БСП. Сохранить данные вне репозитория.

## Final Phase — Polish & Cross-Cutting Concerns

- [x] T010 Провести проходы тестировщика, независимого рецензента и codebase-design по изменённым файлам.
- [x] T011 Сопоставить результаты с критериями, гарантиями и замечаниями ревью.

## Dependencies & Execution Order

Исследование сайта и раннера независимо. US1 предшествует замеру. US2 задаёт остановки для US3. БСП только после проверки модели.

## Implementation Strategy

Сначала документировать действующие результаты. Обособить проект правил для следующего этапа. Проверить одну вертикальную цепочку с реальным раннером, ограничить вывод фактически измеренной областью.
