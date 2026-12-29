# v8-runner

> **Maintained fork.** This repository is developed and released by
> [Ingvar Consulting](https://github.com/IngvarConsulting). It was forked from
> [`alkoleft/v8-runner-rust`](https://github.com/alkoleft/v8-runner-rust) on
> 2026-09-02. See [FORK_NOTICE.md](FORK_NOTICE.md) for provenance, modification,
> source, and AGPL information.

`v8-runner` — командная строка для локального цикла разработки 1С. Она загружает исходники в
информационную базу, запускает проверки и тесты и выгружает изменения обратно в файлы. Вместо
хрупких скриптов и ручных запусков Конфигуратора, EDT и Vanessa Automation разработчик, CI и
AI-агент получают одну воспроизводимую точку входа.

## Зачем

- Быстрый цикл: `push` → `check`/`test` → разбор ошибок.
- Один файл проекта `v8project.yaml` — исходники, рабочая база, инструменты и тесты.
- Наборы исходников в форматах `DESIGNER` и `EDT`: основная конфигурация, расширения,
  внешние обработки и отчёты.
- Изменённые файлы находятся по содержимому — даже с прежним размером и прежним `mtime`.
- Исполнителя каждой операции — агента Конфигуратора, пакетный Конфигуратор или `ibcmd` —
  выбирает [матрица поддержки](docs/CAPABILITIES.md#матрица-поддержки); вручную его назначает
  ключ `providers.<операция>`.
- Для разбора задержек запустите `v8-runner -v --json-message pull main 2>timing.log`.
  Этапы и время попадут в файл, JSON останется в stdout. [Как читать итог](docs/DEEP_DIVE.md#время-команды).
- Машиночитаемый ответ `--json-message` для CI и агентов. С `--events -` ход долгой команды
  идёт событиями NDJSON до итогового конверта. Если агент Конфигуратора сообщил процент
  нативной операции, событие передаёт его вместе с номером шага.
- Рабочий каталог `workPath` (по умолчанию `.build/v8-runner`) — логи, кеши и промежуточные
  файлы, его можно удалить; память о базе живёт в `localPath` (по умолчанию `.local`) и
  удаление `workPath` переживает.

![test-yaxunit](docs/assets/test-yaxunit.png)

## Установка

Каждый выпуск публикует по архиву на платформу: бинарник, этот README, лицензия, уведомление
о форке и `examples/`.

| Архив | Система | Процессор |
| --- | --- | --- |
| `v8-runner-linux-x86_64-musl.tar.gz` | Linux, любой дистрибутив (статическая сборка musl) | Intel/AMD 64 |
| `v8-runner-macos-aarch64.tar.gz` | macOS | Apple Silicon (M1 и новее) |
| `v8-runner-windows-x86_64.zip` | Windows | Intel/AMD 64 |

Mac на Intel не поддерживается с 0.17.2: соберите из исходников `cargo build --release`.

Проверить происхождение выпуска — `gh release verify <tag> --repo IngvarConsulting/v8-runner-rust`;
проверка отдельного архива по манифесту и аттестациям, offline-проверка и история имён файлов —
[docs/RELEASES.md](https://github.com/IngvarConsulting/v8-runner-rust/blob/master/docs/RELEASES.md).

Сборка из исходников — `cargo build --release`, бинарник ляжет в `target/release/v8-runner`.

Раннер поддерживает платформу 1С 8.3.24 и новее
([минимальная версия](docs/CAPABILITIES.md#минимальная-версия-платформы)). `v8-runner platforms`
показывает найденные установки и какую из них возьмёт каждая утилита: без
`tools.platform.version` — выпуск, который пишет формат исходников проекта
([выбор платформы](docs/CONFIGURATION.md#toolsplatformversion)).

## Первый цикл

1. **Проект.** `v8-runner init` — находит наборы исходников и пишет `v8project.yaml` и местный
   слой `v8project.local.yaml` с базой `origin` (по умолчанию `File=.local/db`); что ещё он
   дописывает в `.gitignore` — [CAPABILITIES](docs/CAPABILITIES.md#init).
   Из существующей базы вместо этого:
   `v8-runner clone --from "File=/path/to/ib" --platform-version 8.3.27` — проект и выгрузка
   основной конфигурации в `src/cf` по умолчанию.
2. **Инструменты тестов.** `v8-runner tools download yaxunit --sources` и
   `v8-runner tools download vanessa` — последний выпуск YAxUnit и Vanessa Automation
   ([подробнее](docs/CAPABILITIES.md#tools-download)).
3. **База.** `v8-runner infobase create` — рабочая база по виду цели; копия другой объявленной
   базы с данными — `--from <база>`. Для новой файловой ИБ без исходников используйте
   `--empty` или `--input <файл.cf|файл.dt>`.
4. **Загрузка.** `v8-runner push` — загружает изменённые исходники и применяет конфигурацию к
   базе данных; `--full` грузит набор целиком.
5. **Проверка.** `v8-runner check` — проверка конфигурации Конфигуратором или проекта EDT.
6. **Тесты.** На готовой базе запустите `v8-runner test yaxunit all` или `v8-runner test va`. Для CI добавьте `--junit-dir artifacts/junit` и/или `--allure-dir artifacts/allure-results` ([пример сбора отчётов](docs/CAPABILITIES.md#отчёты-тестов-в-ci)).
   Чтобы проверить новые исходники, сначала выполните `v8-runner push` и убедитесь в успехе.
7. **Обратно в файлы.** `v8-runner pull` — выгружает изменения, сделанные в базе, в исходники.
   Сначала сохраните свои правки отдельно. Раннер может перезаписать их даже без `--force`.
8. **Состояние.** `v8-runner status` показывает изменения исходников, поколения и расширения
   всех объявленных ИБ. Для одной базы выполните `v8-runner status --infobase dev`.

Редактор может объединить [историю исходников и события хода](docs/CAPABILITIES.md#история-исходников)
у `status`, `push` и `pull --force`.

Для работы раннера Git не требуется. В формате DESIGNER команды `status` и `push` учитывают файлы
независимо от правил игнорирования Git. Клиент редактора может передать
[состав проекта по JSONL v2](docs/source-history.md). Для `pull --force` с этим
каналом клиент подтверждает начало наблюдения за выгрузкой до замены каталога.
Затем он передаёт затронутые пути. Разрыв наблюдения останавливает обычный `push`.
Самостоятельный CLI хеширует выгрузку один раз. Первый `push` сам находит изменения.
Базы проекта объявляются в `v8project.local.yaml` картой `infobases`; другую базу выбирает
`--infobase <имя|строка соединения>`. Местный слой хранит пути машины и учётные данные и должен
оставаться вне Git ([CONFIGURATION](docs/CONFIGURATION.md#infobases)). Если `init` не покрывает
структуру репозитория, `v8project.yaml` настраивается вручную по
[docs/CONFIGURATION.md](docs/CONFIGURATION.md).

Почти у каждой команды, которая запускает платформу, есть превью `--dry-run`: план и
выбранный исполнитель без запуска и без создания файлов
([какие команды](docs/CAPABILITIES.md#превью-у-глаголов-работающих-с-платформой)).

## Что умеет

| Зона | Команды | Что делает |
| --- | --- | --- |
| Кеши 1С | [`cache clean`](docs/CAPABILITIES.md#очистка-кешей-1с) | Показывает кеши всех баз профиля Windows. Для удаления добавьте `--apply` |
| Управление хранилищем | [`repo bind`, `unbind`, `lock`, `unlock`, `commit`](docs/CAPABILITIES.md#управление-хранилищем-1с) | Подключает и отключает ИБ, захватывает, освобождает и помещает выбранные объекты через Конфигуратор |
| Хранилище 1С | [`repo locks`](docs/CAPABILITIES.md#захваты-в-хранилище-1с) | Показывает захваты, владельцев и время по пути к каталогу, TCP или HTTP без проекта и установленной 1С |
| Настройка проекта | `init`, `clone`, `tools download`, `infobase create`, `extensions` | Создаёт проект, скачивает инструменты, готовит базу, настраивает расширения |
| Изменения в базе | `push`, `apply`, `reset` | Загружает исходники, применяет конфигурацию к базе данных или отбрасывает непринятое |
| Состояние | `status`, `diff`, `platforms` | Связь каталога и базы, изменения версий объектов, найденные платформы |
| Сеансы | `sessions list`, `terminate`, `deny`, `allow` | Сеансы выбранной базы и окно обслуживания в кластере |
| Проверка | `check`, `test` | Проверка конфигурации, YAxUnit и Vanessa Automation |
| Файлы и пакеты | `pull`, `download`, `convert`, `upload`, `dist`, `make` / `artifacts` | Создаёт поставки CF и обновления CFU из применённой конфигурации. Собирает и загружает `.cf`, `.cfe`, `.epf`, `.erf`. Команда `convert` выгружает EPF/ERF в новый каталог XML/BSL через временную базу |
| Проверка подключения | `infobase check` | Проверяет вход в выбранную базу и сообщает версию клиента 1С |
| Копии закрытой файловой базы | [`infobase snapshot`, `infobase create --from-snapshot`](docs/CAPABILITIES.md#infobase-snapshot) | Создаёт независимые базы из одного снимка без запуска платформы |
| Образ базы | `infobase dump`, `infobase restore` | Сохраняет базу с данными в `.dt` и загружает из него |
| Стенд | `dbms`, `standalone`, `cluster`, `web`, `agent`, `publish` | PostgreSQL, автономный сервер, кластер и агент Конфигуратора раннера, веб-публикация |
| Прямой запуск | `launch <designer\|thin\|thick\|ordinary>` | `--debug <url>` подключает клиент к серверу отладки. `--interactive-login` оставляет вход штатному клиенту 1С без сохранённых в профиле реквизитов |
| Веб-клиент существующей файловой базы на Mac | `standalone start`, затем `standalone status` | Для `standalone.managed` возьмите адрес `http` при `http_ready: true`. Прямой шлюз слушает все интерфейсы |
| Веб-клиент с отладкой | `web publish --prepare-debug`, затем `launch web --web-debug` | Между подготовкой и открытием браузера IDE подключает отладчик к серверу HTTP-отладки |
| Отладка | `debug-server start`, `debug-server status`, `debug-server stop` | Готовит `dbgs` выбранной ИБ, сообщает область отладки и управляет арендой собственного процесса. |

Полный каталог команд, исполнители, коды отказов и ограничения —
[docs/CAPABILITIES.md](docs/CAPABILITIES.md). Прежние имена команд и ключей принимаются один
цикл выпуска — [перечень](docs/CAPABILITIES.md#прежние-имена-команд-и-ключей).

## Документация

- [docs/CAPABILITIES.md](docs/CAPABILITIES.md) — команды, матрица поддержки, отказы,
  несовместимые изменения, текущие ограничения и [запуск клиентского MCP](docs/CAPABILITIES.md#прямой-запуск-и-mcp).
- [docs/CONFIGURATION.md](docs/CONFIGURATION.md) — контракт `v8project.yaml` и местного слоя,
  ключи и правила проверки.
- [docs/DEEP_DIVE.md](docs/DEEP_DIVE.md) — как идёт выполнение: блокировки, публикация,
  память о базе.
- [docs/RELEASES.md](docs/RELEASES.md) — архивы выпуска и проверка их происхождения.
- [SKILL/SKILL.md](SKILL/SKILL.md) — навык для агента, который работает с `v8-runner` в
  проекте 1С.
- [docs/README.md](docs/README.md) — какой источник на что отвечает: код, правила, описания.
- [Архитектура](.specify/memory/arc42/architecture.md) — карта модулей (раздел 5), потоки,
  сквозные механизмы; для контрибьюторов.
- [Разработка](.specify/memory/development.md) — от постановки задачи до ревью.
- [Правила продукта](spec/README.md) — гарантии и их проверки.
- [references/1c/README.md](references/1c/README.md) — сырой внешний корпус справочных
  материалов по 1С, не источник истины проекта.
