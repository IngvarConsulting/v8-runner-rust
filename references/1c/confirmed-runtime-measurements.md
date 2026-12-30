# Замеры на живой платформе

Если не указано иное, факты получены запуском настоящих утилит 1С.
Без установленной платформы они не восстанавливаются, поэтому лежат здесь и пережили
удаление прежнего слоя решений, где были записаны впервые.

Файл описывает поведение платформы, а не обязательства раннера: гарантии живут правилами
в [`spec/rules/`](../../spec/rules/README.md).

Везде, где не сказано иначе, платформа — `8.3.27.2074`.

## Применение конфигурации при открытом веб-сеансе

Windows, платформа 8.5.4.2028. В файловой публикации проверено применение
с завершением веб-сеанса через Конфигуратор и его агента. Для автономного
сервера проверено завершение по UUID перед применением через агента.
Для кластера проверены временный запрет входа, завершение рабочего сеанса,
применение и восстановление доступа. После обновления выгрузки основной
конфигурации и конфигурации базы данных совпали.

В справке `ibcmd config apply` 8.3.24.1819 есть `--session-terminate`.
В справке 8.3.25.1633 доступен также `--session-terminate-message`.

## Регистрации проектов при экспорте EDT

[#674](https://github.com/IngvarConsulting/v8-runner-rust/issues/674), EDT 2026.2.2+21,
Windows, платформа 8.3.27.2342. После переноса импортированного проекта из каталога стадии
`1cedtcli -data <область> -command export --project <копия> --configuration-files <XML>`
вернул 204. Такой же код и сообщение даёт живая регистрация при экспорте из другого
каталога с тем же именем. Копия с другим базовым именем каталога экспортировалась.
`export --project` использует базовое имя каталога как ключ регистрации.
`project-info configuration` выводит поля `Name`, `Location`, `Started` из карты
состояния проекта. `Location` содержит абсолютный зарегистрированный путь даже
для исчезнувшего каталога. При интерактивной коллизии каталог экспорта остаётся пустым.
`delete --yes configuration` на такой
записи вернул 204 с сообщением о закрытом проекте. Поля `Name` и `Location` в
интерактивной сессии одинаковы при русской и английской локали, маркер ошибки локализован.

## Загрузка информационной базы из DT

Замер на файловой базе (выброшенные копии).

| | `ibcmd infobase restore` | Конфигуратор `/RestoreIB` |
| --- | --- | --- |
| цель существует | заменяет, `rc=0`, без вопросов | заменяет, `rc=0`, без вопросов |
| цель отсутствует | `rc=255`, «Отсутствует файл базы данных»; каталог и `1Cv8.cgr.cfl` остаются | создаёт базу, `rc=0` |
| цель отсутствует, есть `--create-database` | создаёт и загружает, `rc=0` | ключа нет, создаёт всегда |
| вход не читается | `rc=255`, «Файл не обнаружен» | не мерено |
| завершение сеансов | `--force`, `--session-terminate-message` | ключа нет |

Шлюза у замены нет ни у одного исполнителя: опечатка в пути стирает данные без вопроса.
Создание ведёт себя по-разному: Конфигуратор создаёт всегда, `ibcmd` без
`--create-database` отказывает — один и тот же вызов даёт разный исход в зависимости от
исполнителя.

## Язык прозы платформы

Замер 12.09.2026. Задача: [#86](https://github.com/IngvarConsulting/v8-runner-rust/issues/86).

Один и тот же факт платформа пишет тремя способами:

- `Конфигурация 'Конфигурация поставщика' недоступна` — по умолчанию установки;
- `Configuration Vendor configuration is not available` — при `/L en`;
- `Konfiguration 'Lieferantenkonfiguration' ist nicht verfügbar` — при `/L de`.

Закрепить язык не помогает. `/L` — ключ Конфигуратора; у `ibcmd` управления языком нет
(ключа не нашли, локаль он игнорирует). Английский при этом доступен всегда: отдельного
пакета `1cv8_en.res` нет, английский несёт `1cv8_root.res`, и любой неизвестный код
языка (`/L ja`, `/L pt`) отвечает по-английски.

Структурные ответы у платформы есть: код выхода `/CompareCfg` равен нулю тогда и только
тогда, когда сравнение состоялось, и ровно тогда появляется файл отчёта; `ibcmd config
extension list` отвечает ключами и значениями на английском (`active: yes`,
`purpose: patch`), от языка не зависящими; `ibcmd config generation-id` возвращает
идентификатор поколения.

Это замеренное основание правила о том, что решение никогда не принимается по прозе
инструмента.

<a id="ssh-dump-189"></a>

## Выгрузка через SSH-шлюз автономного сервера ([#189](https://github.com/IngvarConsulting/v8-runner-rust/issues/189))

15.09.2026 на 8.3.27 команда `infobase-tools dump-ib` через SSH-шлюз привела
к аварийному завершению `ibsrv`. В [описании исходного прогона](https://github.com/IngvarConsulting/v8-runner-rust/blob/e57f8459/docs/CONFIGURATION.md#L404)
точная сборка не указана.

20.12.2026, Windows x64, 1С 8.3.27.2490. Отдельная файловая копия БСП 3.1.
Сервер запущен с отдельными каталогом данных и ключом хоста. В SSH-сеансе
без псевдотерминала после входа администратора ИБ выполнены четыре команды.

```text
ibsrv --data=<srv> --db-path=<копия> --name=probe189 --disable-http-gate --disable-direct-gate --enable-ssh-gate --ssh-address=<адрес> --ssh-port=<порт> --ssh-host-key=<ключ> --schedule-jobs=deny

common connect-ib
config generation-id
infobase-tools dump-ib --file=probe189.dt
config generation-id
```

Без подключения к ИБ шлюз отказал в выгрузке. После подключения сообщил об успехе.
В каталоге пользователя под `<srv>/users-data` появился `probe189.dt` размером
146 039 012 байт. В том же сеансе второй запрос вернул то же поколение.
Через пять секунд после закрытия сеанса исходный процесс сервера оставался жив.

Падение в этом прогоне не повторилось. Восстановление из файла не проверяли.
Для матрицы сайта и справки сохраняется выбор Конфигуратора по прямому шлюзу
для `infobase dump` и `infobase restore`. Ограничение раннера не означает,
что выгрузка через SSH приводит к падению на всех сборках 8.3.27.

## Агентский режим и автономный сервер

Замер 13.09.2026. Задача: [#82](https://github.com/IngvarConsulting/v8-runner-rust/issues/82).

**Агентский режим Конфигуратора и SSH-шлюз автономного сервера — один и тот же shell.**
Баннеры и приглашения разные (`designer>` и `user@DefAlias>`), а `help config` совпадает
побайтно: `dump-cfg`, `dump-config-to-files`, `load-cfg`, `load-config-from-files`,
`generation-id`, `extensions …`, `manage-cfg-support`, `sign-cfg`, `update-db-cfg`,
`dump-ib`, `restore-ib`. Отдельный процесс Конфигуратора для автономного сервера не нужен.

**Покрытие у этого shell'а своё.** В нём нет `check-config`, `CompareCfg`, `MergeCfg` —
они остались у пакетного Конфигуратора. Ответы приходят массивом JSON с закрытым
множеством `error-type`, чего у пакетного режима нет.

**Аутентификация подчиняется правилу пакетного Конфигуратора.** База без пользователей:
агент принимает пустой логин с пустым паролем, шлюз — пустой пароль только с пустым именем
(замер 06.10.2026 на 8.3.27.2074, «Сеансы автономного сервера через SSH-шлюз»; запись 13.09
о «любом имени» он не подтвердил). База с
пользователями: только пользователь ИБ и его пароль. Пользователя «по умолчанию» нет.

**Готовность зависит от среды, а не от конфига.** `ibcmd --pid` отвечает через 10–20 с
после старта автономного сервера; в одной из замеренных конфигураций — с
`--enable-extended-designer-features` — не ответил за десять минут. `ibcmd --pid config
export` пишет ноль файлов и не завершается. `ibcmd --remote=ssh://` без терминала работает,
если ключ хоста уже есть в `~/.ssh/known_hosts`; терминал нужен только для подтверждения
неизвестного ключа, без него `ibcmd` падает с SIGSEGV (замер 06.10.2026).

**Раскладка файлов у агента своя.** Все пути команд агент разрешает относительно
`<AgentBaseDir>/<каталог пользователя>`; соответствие «пользователь → каталог» он сам
пишет в `<AgentBaseDir>/agentbasedir.json` (пустой логин → `0`). Абсолютный путь
трактуется как относительный и укладывается под тот же каталог; `..` выходит на уровень
`AgentBaseDir`, но не выше. Шлюз `ibsrv` делает то же относительно каталога
`--users-data`, а в сообщении называет файл `local:///gate.cf`. Выгрузка
`dump-config-to-files` побайтно совпадает с `ibcmd infobase config export` той же базы
(128 файлов, `diff -rq` пуст).

**Ключ хоста.** При `/AgentSSHHostKeyAuto` агент публикует ключ из
`~/.1cv8/1C/1cv8/host_id` — путь замерен только на Linux, на сборке 8.3.27.1859. Строки
замера — в [`designer-agent/request-surface.md`](designer-agent/request-surface.md).

**Внешний клиент SSH не годится.** Замеренный рецепт через `SSH_ASKPASS_REQUIRE=force`
требует OpenSSH ≥ 8.4, чего на Windows не гарантировано, а пустое имя пользователя
внешний клиент принимает только через `-l ''`. Поэтому клиент SSH у раннера свой,
в процессе (`russh`).

**Исполнитель без платформы существует и в умолчания не годится.** `ibcmd-rs` (Павел
Чегодаев) конвертирует XML↔CF без Конфигуратора с байтовой точностью 98,9 % против
родной выгрузки.

## Идентификатор поколения

Замер 14.09.2026. Идентификатор поколения отдают все три исполнителя:
`/GetConfigGenerationID` у пакетного Конфигуратора, `ibcmd config generation-id` и
агентская сессия. По сессии ответ приходит примерно за секунду, отдельным процессом — за
четыре и больше.

Токен основной конфигурации у Конфигуратора и `ibcmd` совпал побайтно. **Токены одного и
того же расширения у них различаются, пока у расширения есть непринятое**: `ibcmd` читает
загруженное, Конфигуратор — применённое; после применения они совпадают (уточнено 08.10.2026,
раздел «Поколение после применения и после загрузки без применения»). Поэтому сравнение
значений от разных инструментов ничего не доказывает.

Прежняя запись о провайдерах утверждала, что у пакетного Конфигуратора `generation-id` нет;
этот замер её опровергает.

### Поколение и файлы выгрузки (#571)

Замер 09.11.2026, 8.3.27.2342, Windows, файловая база из
`tests/fixtures/designer/configuration`. **Токена поколения нет ни в `ConfigDumpInfo.xml`, ни
в другом файле выгрузки** — у `ibcmd config export`, `/DumpConfigToFiles` и агентской
`config dump-config-to-files`. Искали весь токен, его первые 32 знака, они же как GUID в
обоих порядках байт и задом наперёд. Токен не равен `configVersion` корня `Configuration`.

- Основная конфигурация без расширений: токен у `ibcmd`, Конфигуратора и агента один и тот же.
- Выгрузка поколение не меняет.
- После частичной загрузки одного модуля общей команды и `/UpdateDBCfg` токен у Конфигуратора и
  агента сменился одинаково, а в выгрузке `-update` (у `ibcmd` — `--sync`) сменились
  `configVersion` только у этой команды и её модуля; у корня — нет.

Вывод: поколение после выгрузки нельзя прочесть из её файлов, только отдельным вызовом
исполнителя.

## Идентификатор поколения у базы СУБД в кластере

Замер 06.10.2026. Задача: [#184](https://github.com/IngvarConsulting/v8-runner-rust/issues/184). Платформа 8.5.4.1878 (кластер в Docker linux/amd64 под эмуляцией на macOS, PostgreSQL 17.10; стенд — в разделе «Кластер в Docker: стенд»).

**Конфигуратор не замерен — нет подходящей лицензии.** `1cv8 DESIGNER /S 'onec.localhost:1541\v8rm_x2' /DisableStartupDialogs /DisableStartupMessages /Out <файл> /GetConfigGenerationID`:

- с Mac — rc=1, 12 с, `/Out` (UTF-8 с BOM, CRLF): `Операция не может быть выполнена с текущим составом лицензий.` /
  `Сервер 1С:Предприятия использует лицензию для разработчиков. Запуск клиентского приложения Конфигуратор с лицензией ПРОФ или КОРП запрещён. …`;
- из контейнера `srv` (`xvfb-run`, пользователь `onec`) — rc=1, ~20 с, `/Out`: `Не найдена лицензия. Не обнаружен ключ защиты программы или полученная программная лицензия!`;
- `license-distribution=allow` у базы не помог ни там, ни там. Linux-клиент `client` с лицензией разработчика всё
  время замера был в состоянии `Restarting (255)`. Поэтому формат `/Out` при успехе, совпадение с `ibcmd` и
  поведение после `/LoadConfigFromFiles` и `/UpdateDBCfg` у Конфигуратора в кластере не получены.

**`ibcmd`** — внутри `srv` (на Mac PostgreSQL недоступен), пароль СУБД через `-W` со stdin.

| Шаг на базе `v8rm_g` | rc | stdout | Время |
| --- | --- | --- | --- |
| пустая база (`rac infobase create --create-database`) | 0 | `2af84151e959af78eab1cb38d137eedf33543af5` | ~20 с |
| то же значение у пустых баз из `rac` без `--create-database` и из `CREATEINFOBASE` в готовую БД | 0 | `2af84151e959af78eab1cb38d137eedf33543af5` | |
| `config import /exchange/v8rm/cfg` (загрузка без применения) | 0 | `[INFO] Импорт конфигурации из XML...` / `…успешно завершен` | ~20 с |
| после загрузки | 0 | `29579ceccaf9ef9b04b0e500bc90ab1aec7370ab` — изменился | |
| два чтения подряд без изменений | 0 | одно и то же значение | |
| повторный `config import` тех же файлов | 0 | `5035e5fb13d070a05bfc4b18832e11436c660219` — **снова изменился** | |
| `config apply --force` (и с `--dynamic=disable`) | 139 | `[INFO] Обновление конфигурации базы данных...` / `…Проверка корректности метаданных...` / `…Обработка структуры базы данных...`; stderr `qemu: uncaught target signal 11 (Segmentation fault) - core dumped` | ~13 с |
| после упавшего `apply` | 0 | `5035e5…` — без изменений | |
| `--extension=NoSuchExt` | 255 | stderr `Расширение конфигурации не найдено.` | |
| БД без ИБ (брошенная после сбоя) | 255 | stderr `[WARN] Поколение информационной базы не найдено: db:head` и та же строка без `[WARN]` | |
| БД нет | 255 | stderr `Соединение с сервером баз данных разорвано администратором` / `…база данных "v8rm_none" не существует` | 4 с |

Формат ответа: в stdout сначала приглашение `-W` (`Введите пароль для подключения к базе данных: ` и перевод
строки), затем 40 строчных hex-символов и `\n`. В stderr при каждом обращении к PostgreSQL — три строки
`ПРЕДУПРЕЖДЕНИЕ:  нет незавершённой транзакции` (уведомления сервера СУБД), в том числе при rc=0.
**Значение пустой базы зависит от версии платформы, а не от вида базы.** Пустая база в кластере 8.5.4
отдаёт постоянное `2af84151e959af78eab1cb38d137eedf33543af5`. Контроль на файловых базах того же дня
(`ibcmd infobase create`, затем `ibcmd infobase config generation-id`, обе `rc=0`): 8.3.27.2074 — сорок
нулей, 8.5.4.1878 — то же `2af84151…`.
Поведение после применения не замерено: `apply` под эмуляцией QEMU падает дважды подряд.

```sh
# внутри srv; пароль СУБД — со stdin:
docker compose exec -T db cat /run/secrets/postgres_password | docker compose exec -T -u onec srv \
  ibcmd config generation-id --dbms=PostgreSQL --db-server=db --db-name=v8rm_g --db-user=postgres -W
… ibcmd config import /exchange/v8rm/cfg --dbms=PostgreSQL --db-server=db --db-name=v8rm_g --db-user=postgres -W
… ibcmd config apply --force [--dynamic=disable] --dbms=PostgreSQL --db-server=db --db-name=v8rm_g --db-user=postgres -W
# Конфигуратор (отказ по лицензии):
/opt/1cv8/8.5.4.1878/1cv8 DESIGNER /S 'onec.localhost:1541\v8rm_x2' /DisableStartupDialogs /DisableStartupMessages \
  /Out <файл> /GetConfigGenerationID
docker compose exec -T -u onec srv xvfb-run -a /opt/1cv8/x86_64/8.5.4.1878/1cv8 DESIGNER /S 'onec.localhost:1541\v8rm_x2' \
  /GetConfigGenerationID /DisableStartupDialogs /DisableStartupMessages /Out /exchange/v8rm/g1.out
```

**Вывод для потребителей.** Чтение поколения (#215): у `ibcmd` значение — последняя непустая строка stdout,
40 hex; приглашение `-W` и предупреждения PostgreSQL в stderr ответом не являются и при rc=0. Читать до и после
операции тем же инструментом. Токен меняется уже от загрузки без применения и от повторной загрузки тех же файлов,
поэтому сравнение токенов (#167) отвечает только на вопрос «трогали ли основную конфигурацию с прошлого чтения», а
не «совпадает ли содержимое»: равенство — изменений не было, неравенство — была запись, возможно того же самого.
«Сорок нулей» как признак пустой базы держится только на 8.3.27: на 8.5.4 пустая база — и файловая, и в
кластере — отдаёт `2af84151e959af78eab1cb38d137eedf33543af5`.
Для нативной 8.3.27 эти два вопроса проверены отдельно в следующем замере.

### Нативный Windows-кластер 8.3.27 (#184)

Замер 17.11.2026, Windows 11 x64, 1С 8.3.27.2074, Postgres Pro 1C 17.11. База создана
`rac infobase create --create-database` в отдельном кластере с временными каталогами реестра 1С и СУБД.
В пустую ИБ загружена конфигурация `tests/fixtures/designer/configuration`.

| Состояние ИБ | Токен основной конфигурации, одинаковый у обоих инструментов | Строки `Config` / `ConfigSave` |
| --- | --- | --- |
| После создания `vr184designer` | `0000000000000000000000000000000000000000` | 0 / 0 |
| После `/LoadConfigFromFiles`, без применения | `9cfb5191642f5749b4cb8392df65924300000000` | 0 / 53 |
| После `/UpdateDBCfg -Dynamic-` | `9cfb5191642f5749b4cb8392df65924300000000` | 53 / 0 |
| После создания `vr184ibcmd` | `0000000000000000000000000000000000000000` | 0 / 0 |
| После `ibcmd config import`, без применения | `ead1d8939ba00d48ad5a4a2cecd1dcf500000000` | 0 / 54 |
| После `ibcmd config apply --force --dynamic=disable` | `ead1d8939ba00d48ad5a4a2cecd1dcf500000000` | 53 / 0 |

Оба чтения в каждом состоянии, загрузка и применение вернули код 0. У Конфигуратора
файл `/Out` содержал BOM UTF-8, 40 строчных hex-символов и CRLF (45 байт). У `ibcmd`
stdout содержал 40 строчных hex-символов и `0A 0D 0A` (43 байта), stderr был пуст.
Запросы к таблицам PostgreSQL подтвердили, что после загрузки записи были только в
`ConfigSave`, а после применения только в `Config`. В первом цикле совпал и агрегированный
MD5 содержимого перенесённых записей `BinaryData`; во втором число записей изменилось.

```text
rac infobase create --cluster=<uuid> --create-database --name=<db> --dbms=PostgreSQL "--db-server=127.0.0.1 port=23040" --db-name=<db> --db-user=postgres --db-pwd=<пароль-СУБД> --locale=ru --scheduled-jobs-deny=on 127.0.0.1:23002
1cv8 DESIGNER /S "127.0.0.1:23001\<db>" /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл> /GetConfigGenerationID /Exit
1cv8 DESIGNER /S "127.0.0.1:23001\vr184designer" /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл> /LoadConfigFromFiles <фикстура> /Exit
1cv8 DESIGNER /S "127.0.0.1:23001\vr184designer" /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл> /UpdateDBCfg -Dynamic- /Exit
ibcmd infobase --data=<каталог> --dbms=PostgreSQL "--db-server=127.0.0.1 port=23040" --db-name=<db> --db-user=postgres --db-pwd=<пароль-СУБД> config generation-id
ibcmd infobase --data=<каталог> --dbms=PostgreSQL "--db-server=127.0.0.1 port=23040" --db-name=vr184ibcmd --db-user=postgres --db-pwd=<пароль-СУБД> config import <фикстура>
ibcmd infobase --data=<каталог> --dbms=PostgreSQL "--db-server=127.0.0.1 port=23040" --db-name=vr184ibcmd --db-user=postgres --db-pwd=<пароль-СУБД> config apply --force --dynamic=disable
```

Для #215 пригодна та же форма чтения, что у файловой цели. После кода 0 снять
BOM и принять последнюю непустую строку из `/Out` Конфигуратора или stdout `ibcmd`,
если она состоит из 40 шестнадцатеричных знаков. В обоих циклах
токен изменился при загрузке и сохранился после применения. Равенство токенов до и
после применения не доказывает, что конфигурация БД осталась прежней. Для #167
сравнивают токены одного исполнителя; совпадение ответов двух инструментов наблюдалось
здесь только у основной конфигурации. Сорок нулей у пустой базы не идентифицируют ИБ.

## Кодировка ответа `ibcmd` на Windows

Замер 06.11.2026. Задача: [#219](https://github.com/IngvarConsulting/v8-runner-rust/issues/219). Платформы 8.3.24.1819 и 8.3.27.2342, Windows 11, кодовые страницы OEM 866 и ANSI 1251.

`ibcmd`, вывод которого перенаправлен в канал, пишет stdout и stderr в кодовой странице OEM, а не в
UTF-8. Ответ `config export status` на 8.3.27 начинается так: `modified: AccountingRegister.`, затем
имя в cp866. С ключом `--out=<файл>` (принят на 8.3.24.1819 и 8.3.27.2342) список уходит в файл в UTF-8
с BOM и CRLF, без изменений файл содержит один BOM, а в stdout идут строки `[INFO]` в UTF-8. Конфигуратор
пишет файл `-getChanges` в UTF-8 с BOM. Другие страницы OEM не замерены.

`ibcmd config export status --base=<файл>` принят на 8.3.24.1819: `rc=0`. Без изменений ответ пуст,
одна изменённая вручную версия в файле на 8.3.27 даёт одну строку `modified:`. После загрузки
фикстуры через `push` файл версий фикстуры даёт `modified:` у всех 46 объектов; файл из выгрузки той
же базы даёт пустой ответ. `pull` при неизменном поколении файл версий не обновляет, `pull --force` обновляет: следующий ответ пуст.

`/CompareCfg` на обеих версиях пишет отчёт в UTF-16LE с BOM. Несуществующий поставщик: `rc=1`,
«Конфигурация 'Конфигурация поставщика' недоступна». Фикстура формата 2.20 на 8.3.24 не загружается,
поэтому список с именованными объектами на 8.3.24 не проверен.

## Список изменений выгрузки: `-getChanges`

Замер 06.10.2026. Задача: [#173](https://github.com/IngvarConsulting/v8-runner-rust/issues/173). Платформа 8.3.27.2074, macOS.

Файловая база, созданная `ibcmd infobase create` и заполненная фикстурой
`tests/fixtures/designer/configuration` (`/LoadConfigFromFiles` + `/UpdateDBCfg`). Каждый вызов
ниже — отдельный процесс Конфигуратора, 2,4–3,5 с; `<W>` — рабочий каталог замера. Префикс
всех вызовов Конфигуратора:

```text
1cv8 DESIGNER /F <W>/ib /DisableStartupDialogs /DisableStartupMessages <команда> /Out <W>/out/<метка>.log
```

**Главное: `-getChanges` ничего не выгружает.** С этим ключом команда только вычисляет список и
пишет файл; каталог выгрузки остаётся побайтно прежним, у файлов не меняется даже время
изменения (`find -newermt` после вызова — 0 файлов), `ConfigDumpInfo.xml` тоже не трогается. Это
проверено и с `-update`, и без него, и в случае `FullDump`. Чтобы получить и список, и выгрузку,
нужны два вызова подряд: сначала `-getChanges`, затем `-update`.

**Формат файла.** UTF-8 с BOM, строки через CRLF, одна запись на строку, в конце CRLF. В записи —
вид изменения и полное имя объекта метаданных, не путь к файлу. Сначала `New:`, затем `Modified:`
по возрастанию имени. Нет изменений — файл из одного BOM (3 байта). Наблюдали ровно три вида
записей: `New: <объект>`, `Modified: <объект>` и одиночную строку `FullDump`. Записи `Deleted`
не было ни разу: удаление объекта или реквизита давало `FullDump`. Исчерпывающим это множество
не считаем: оно собрано по сценариям ниже, а не по документации.

```text
00000000: efbb bf4d 6f64 6966 6965 643a 2043 6f6d  ...Modified: Com
00000010: 6d6f 6e4d 6f64 756c 652e d09e d0b1 d189  monModule.......
00000020: d0b8 d0b9 d09c d0be d0b4 d183 d0bb d18c  ................
00000030: 310d 0a4d 6f64 6966 6965 643a 2043 6f6d  1..Modified: Com
00000040: 6d6f 6e4d 6f64 756c 652e d09e d0b1 d189  monModule.......
00000050: d0b8 d0b9 d09c d0be d0b4 d183 d0bb d18c  ................
00000060: 312e 4d6f 6475 6c65 0d0a                 1.Module..

00000000: efbb bf46 756c 6c44 756d 700d 0a         ...FullDump..
```

Имена — те же, что в атрибуте `name` у `ConfigDumpInfo.xml`: `Catalog.Справочник3` соответствует
`Catalogs/Справочник3.xml`, `CommonModule.ОбщийМодуль1.Module` —
`CommonModules/ОбщийМодуль1/Ext/Module.bsl`, `Role.Администратор.Rights` —
`Roles/Администратор/Ext/Rights.xml`, `Configuration.Конфигурация` — `Configuration.xml`.
Для путей имена придётся отображать самим.

### Сценарии: список против диска

Каждый сценарий: правка в базе, затем `-update -getChanges` по копии прежней выгрузки, затем
обычный `-update` по другой копии. Файлы копии заранее помечались старой датой, `diff -rq` шёл
против выгрузки «до».

| Правка в базе | `-getChanges` | `-update`: перезаписано файлов (mtime) | `-update`: изменилось по содержимому |
| --- | --- | --- | --- |
| нет | пустой (BOM) | — | — |
| модуль, частичная загрузка `Module.bsl` | `Modified:` модуль и `.Module` | 2 + `ConfigDumpInfo.xml` (`ОбщийМодуль1.xml`, `Module.bsl`) | `Module.bsl`, `ConfigDumpInfo.xml` |
| свойство справочника, частичная загрузка его XML | `Modified: Catalog.Справочник3` | 1 + `ConfigDumpInfo.xml` | эти же 2 файла |
| новый справочник, частичная загрузка `Configuration.xml` и его XML | `New: Catalog.Справочник3` и `Modified:` для всех 50 объектов | все 52 | новый файл, `Configuration.xml`, `Module.bsl` (правка предыдущего шага), `ConfigDumpInfo.xml` |
| удалён объект `Бот1`, частичная загрузка `Configuration.xml` | `FullDump` | все | `Configuration.xml`, `ConfigDumpInfo.xml`, удалён каталог `Bots/` |
| удалён реквизит регистра, частичная загрузка XML регистра | `FullDump` | все 51 | XML регистра, `ConfigDumpInfo.xml` |
| полная загрузка того же дерева без изменений | `Modified:` для всех 50 объектов, `New` нет | — | побайтно ничего |
| полная загрузка: правка модуля и свойства, новый объект, удалён `Отчет1` | `FullDump` | все 51 | 4 файла, `ConfigDumpInfo.xml`, удалён `Reports/` |

Что из этого следует:

- Список описывает **версии** объектов (`configVersion` в `ConfigDumpInfo.xml`), а не содержимое
  файлов. Полная загрузка или добавление объекта через `Configuration.xml` обновляют версию у всех
  объектов. Тогда весь список — `Modified`, `-update` переписывает все файлы, а по содержимому
  меняется 0–4 файла. Для объектов без `FullDump` множество перезаписанных `-update` файлов
  совпало со списком.
- `FullDump` — платформа переходит на полную выгрузку. При удалении реквизита изменилась версия
  одного объекта (`diff` по `ConfigDumpInfo.xml`: одна строка версии, одна удалённая строка), а
  `-update` переписал все 51 файл. Вызов с `-getChanges` заранее говорит, что выгрузка будет
  полной.
- `-update` удаляет файлы удалённых объектов (каталоги `Bots/`, `Reports/`), но посторонние файлы
  оставляет (`stray.txt`, `Catalogs/stray.xml` пережили и обычный `-update`, и `FullDump`).
  Полная выгрузка **без** `-update` в существующий каталог не удаляет ничего: `Bots/Бот1.xml`
  остался, хотя объекта в конфигурации уже нет.

### Вопросы задачи

| Вопрос | Ответ |
| --- | --- |
| (1) `-getChanges` с `-update`, без `-configDumpInfoForChanges` | работает, `rc=0`, `/Out` пуст (BOM и перевод строки) |
| `-getChanges` без `-update`, в каталоге есть `ConfigDumpInfo.xml` | работает так же: тот же список, `rc=0`, каталог не трогается |
| (3) `-getChanges` без `-update` в несуществующий каталог | `rc=1`, «Не удалось найти файл версий - …/ConfigDumpInfo.xml.», файла нет |
| (3) `-update -getChanges`: каталога нет, каталог пуст или в нём нет `ConfigDumpInfo.xml` | `rc=1`, та же фраза, файла нет |
| (3) `-update -getChanges`: `ConfigDumpInfo.xml` испорчен | `rc=1`, «Ошибка разбора XML: … Document is empty», файла нет |
| (3) `-update -getChanges`: в `ConfigDumpInfo.xml` `version="2.17"` | принят, `rc=0`, обычный список |
| (3) `-update [-force] -getChanges`: в `ConfigDumpInfo.xml` `version="9.99"` | `rc=1`, «Неизвестная версия формата 9.99 …»; `-force` не помогает |
| обычный `-update` (без `-getChanges`) в тех же случаях: нет каталога, нет файла, файл испорчен (и с `-force`) | `rc=1`, те же сообщения; молча на полную выгрузку платформа не переходит |
| (4) совпадение со списком на диске | см. таблицу сценариев: список — надмножество изменений содержимого, объекты, а не пути; при `FullDump` перечня нет вовсе |

Платформа сама переходит на полную выгрузку только в одном замеренном случае: при `-update` по
целому `ConfigDumpInfo.xml`, когда в конфигурации что-то удалено. Об этом сообщает `FullDump`.
Отсутствующий или испорченный `ConfigDumpInfo.xml` полной выгрузкой не заканчивается: `-update`
отказывает с `rc=1`.

### Открытый файл у `-listFile` и `-getChanges`

Замер 06.11.2026. Windows 11, файловые базы, 8.3.24.1819 и 8.3.27.2342: результаты совпали. Файл
другого процесса открыт с разрешением совместного чтения, записи и удаления.

| Вызов `/DumpConfigToFiles` | Файл открыт у другого процесса | Результат |
| --- | --- | --- |
| `-partial -listFile` | нет | `rc=0` |
| `-partial -listFile` | нет, файл с атрибутом `TEMPORARY` | `rc=0` |
| `-partial -listFile` | на чтение | `rc=0` |
| `-partial -listFile` | на запись | `rc=1`, «Ошибка чтения файла-списка выгружаемых объектов метаданных» |
| `-update -getChanges` | нет | `rc=0`, список записан |
| `-update -getChanges` | на запись | `rc=1`, «Ошибка приемника потока», файл пуст |

Текст списка в этих вызовах один и тот же; после закрытия файла тот же вызов успешен. Значит, файл
надо закрывать до запуска Конфигуратора. Раннер держал открытый `NamedTempFile` и получал эти отказы:
`pull --object` падал с кодом 4, а прогноз молча становился `UNKNOWN`. После закрытия дескриптора файл
`tempfile` сохраняет атрибут `TEMPORARY`, и это не мешает: `pull` по изменившемуся через раннер назвал
режим `INCREMENTAL` на обеих версиях.

`ibcmd config save` не находит цель с приставкой `\\?\` и сообщает `file://\\?\…`, код -1. Путь без
приставки успешен. Проверено через `download` раннера на 8.3.24.1819 и 8.3.27.2342.

### `-configDumpInfoForChanges <файл>`

| Вызов | Результат |
| --- | --- |
| `-update -getChanges <ch> -configDumpInfoForChanges <cdi>` в непустой каталог | `rc=1`, «Каталог … не пуст.» |
| то же в несуществующий или пустой каталог | `rc=0`, список считается против `<cdi>`, а не против каталога; каталог не создаётся |
| `-getChanges <ch> -configDumpInfoForChanges <cdi>` без `-update`, каталога нет | `rc=0`, тот же список |
| старый `<cdi>`, после которого был удалён реквизит | `FullDump` |
| `-update -configDumpInfoForChanges <cdi>` **без** `-getChanges`, каталога нет | `rc=0`, **выгружает только изменённое**: `ConfigDumpInfo.xml` (полный, новый) + `CommonModules/ОбщийМодуль1.xml` + `.../Ext/Module.bsl` |
| то же со старым `<cdi>` (случай `FullDump`) | `rc=0`, полная выгрузка, 51 файл |
| `-configDumpInfoForChanges` без `-update` и `-getChanges` | `rc=1`, «Использование ключа -configDumpInfoForChanges возможно только совместно с ключами -update и/или -getChanges» |

Справочник (`DumpConfigToFiles.md`) пишет, что `-configDumpInfoForChanges` используется только
вместе с `-update` **и** `-getChanges`. Платформа принимает «и/или», а с одним `-update` даёт
выгрузку дельты в пустой каталог.

### `ibcmd config export status` (найдено попутно)

`ibcmd help config` в 8.3.27 описывает `config export status --base=<ConfigDumpInfo>
[--short] [--out=<file>] [--extension=<name>]`: изменения базы относительно сохранённого файла
версий. Тот же вид ответа, только в своём словаре:

```text
ibcmd config export status --db-path=<W>/ib --base=<W>/infos/cdi_d8.xml --out=<W>/st.txt          → rc=0
  ﻿modified: CommonModule.ОбщийМодуль1
  modified: CommonModule.ОбщийМодуль1.Module
ibcmd config export status --db-path=<W>/ib --base=<W>/infos/cdi_d8.xml --short --out=<W>/st.txt  → rc=0
  ﻿M: CommonModule.ОбщийМодуль1
  M: CommonModule.ОбщийМодуль1.Module
ibcmd config export status ... --base=<W>/infos/cdi_d7.xml          → ﻿modified: all
ibcmd config export status ... --base=<W>/infos/cdi_d7.xml --short  → ﻿M: all
```

Тоже UTF-8 с BOM и CRLF. Случай, в котором Конфигуратор пишет `FullDump`, у `ibcmd` выглядит как
`modified: all` / `M: all`. Расширение без изменений против своего `ConfigDumpInfo.xml` — `rc=0`,
пустой вывод. Время — около 5 с на вызов.

### Перезапись `-update` на Windows: Конфигуратор и агент (#571)

Замер 09.11.2026, 8.3.27.2342 и 8.5.4.2028, Windows 11, файловая база с фикстурой
`tests/fixtures/designer/configuration` (51 файл выгрузки; на 8.3.24 фикстура формата 2.20 не
загружается). Перезаписанным считается файл со временем изменения не раньше начала выгрузки.
У Конфигуратора `/DumpConfigToFiles <каталог> -update`, у агента
`config dump-config-to-files --dir=<каталог> --update`; у обоих и на обеих версиях одно и то же:

| Правка в базе | Перезаписано (51 файл вместе с `ConfigDumpInfo.xml`) |
| --- | --- |
| нет | 1: `ConfigDumpInfo.xml` |
| один модуль, частичная загрузка и `/UpdateDBCfg` | 3: `ConfigDumpInfo.xml` и 2 файла объекта |
| то же дерево загружено полностью, `/UpdateDBCfg` | все 51 |

Подтверждает на Windows и у агента вывод замера на macOS: когда версии всех объектов меняются,
выгрузка с обновлением переписывает все файлы, хотя по содержимому меняется мало. Перезапись
всего дерева видна по факту, после выгрузки, без `-getChanges`.

Удаление вложенной формы — тоже `FullDump`. База КА (8.3.27.2342, Windows, Конфигуратор): у
справочника `БанкиУниверсальногоОбмена` из XML убраны форма `ФормаЭлемента` и ссылка на неё как
на основную, каталог `Forms/` удалён, частичная загрузка XML справочника и `/UpdateDBCfg` — 124 с;
затем `/DumpConfigToFiles <прежняя выгрузка> -update -getChanges <файл>` (22 с) записал одну
строку `FullDump`. Вместе с замером на macOS (удалённый объект, удалённый реквизит) — удаление
элемента платформа выгружает как полную выгрузку.
Затем `/DumpConfigToFiles <та же выгрузка> -update` (601 с) переписал все 113 219 файлов дерева
(время изменения не раньше начала выгрузки) и удалил каталог `Forms/` удалённой формы. Полная
перезапись при удалении элемента видна по факту, после выгрузки.

### Командные строки

```text
/LoadConfigFromFiles <W>/src_cfg /UpdateDBCfg
/DumpConfigToFiles <W>/d0
/DumpConfigToFiles <W>/d_fullgc -getChanges <W>/ch.txt                                 # каталога нет → rc=1
/DumpConfigToFiles <W>/dA -getChanges <W>/chA.txt                                      # каталог с ConfigDumpInfo → rc=0
/DumpConfigToFiles <W>/dB -update -getChanges <W>/chB.txt
/LoadConfigFromFiles <W>/src3 -files "CommonModules/ОбщийМодуль1/Ext/Module.bsl" -partial /UpdateDBCfg
/LoadConfigFromFiles <W>/src3 -files "Configuration.xml,Catalogs/Справочник3.xml" -partial /UpdateDBCfg
/LoadConfigFromFiles <W>/src3 -files "Configuration.xml" -partial /UpdateDBCfg          # удаление Бот1
/LoadConfigFromFiles <W>/src3 -files "AccumulationRegisters/РегистрНакопления1.xml" -partial /UpdateDBCfg
/DumpConfigToFiles <W>/dX -update -getChanges <W>/chX.txt
/DumpConfigToFiles <W>/dX -update
/DumpConfigToFiles <W>/dX -update -force -getChanges <W>/chX.txt
/DumpConfigToFiles <W>/dU -update -getChanges <W>/ch.txt -configDumpInfoForChanges <W>/infos/cdi.xml
/DumpConfigToFiles <W>/dV3 -update -configDumpInfoForChanges <W>/infos/cdi.xml
```

### Вывод для потребителей

- **`diff` (#219).** Годится как дешёвый вопрос «что изменилось в базе относительно этой
  выгрузки», без выгрузки и без записи в дерево: один вызов около 3 с, каталог не трогается. Но
  ответ — объекты метаданных, а не файлы: для показа путей нужно отображение имён в пути. Ответ
  описывает версии, а не содержимое: после полной загрузки или добавления объекта через
  `Configuration.xml` все объекты значатся `Modified`, хотя по содержимому изменилось 0–4 файла.
  Удалений список не называет совсем: вместо них приходит `FullDump`. Тот же ответ без
  Конфигуратора даёт `ibcmd config export status --base`.
- **Режим выгрузки (#166).** Узнать можно, но только **заранее** и отдельным вызовом: `FullDump`
  в ответе `-getChanges` (у `ibcmd` — `modified: all`) значит, что `-update` по этому
  `ConfigDumpInfo.xml` будет полным. После выгрузки ключ ничего не сообщает, потому что в одном
  вызове с выгрузкой он не работает. Между двумя вызовами база может измениться. Случаев «нет
  или испорчен `ConfigDumpInfo.xml`» признак не покрывает: и `-getChanges`, и `-update` в них
  дают `rc=1`, а не полную выгрузку. Вопрос о признаке возвращается владельцу. Признак есть,
  но это прогноз отдельным вызовом, а не отчёт самой выгрузки.
- **Память после выгрузки (#53).** Напрямую нет. Список нужно получить до выгрузки, и он
  перечисляет перезаписанные объекты, а не изменённые файлы (при массовом `Modified`
  перезаписаны все файлы). При `FullDump` список пуст по смыслу. Удаления не названы, а
  посторонние файлы `-update` оставляет. Надёжнее сверять `ConfigDumpInfo.xml` до и после
  выгрузки: изменившиеся `configVersion` и пропавшие строки дают ровно перезаписанные и
  удалённые объекты. Это сравнение двух файлов, без лишнего вызова платформы.
  `-update -configDumpInfoForChanges` в пустой каталог даёт только изменившиеся файлы, а это
  готовая дельта — если раннеру нужна дельта, а не отчёт.

## Список расширений и выгрузка каждого

Замер 06.10.2026. Задача: [#187](https://github.com/IngvarConsulting/v8-runner-rust/issues/187). Платформа 8.3.27.2074, macOS.

Новая файловая база с фикстурой `configuration`. В неё загружены два расширения: `Расширение1`
— фикстура `tests/fixtures/designer/extension`; `Расширение2` — её копия, в которой заменены
`Name`, префикс `Расш1_` → `Расш2_` и все uuid, кроме `xr:ClassId` и
`ExtendedConfigurationObject`. С новыми `ClassId` загрузка отказывает:
«Неверный идентификатор класса хранимого объекта», `rc=1`. Затем `Расширение2` выключено
через `ibcmd config extension update --active=no`.

### Кто как отдаёт список

| Исполнитель | Вызов | Что отдаёт | Выключенное расширение | Время |
| --- | --- | --- | --- | --- |
| пакетный Конфигуратор | `/DumpDBCfgList -AllExtensions` | только имена, по одному на строку, в `/Out` (UTF-8 с BOM) | в списке, признака активности нет | 2,9 с |
| пакетный Конфигуратор | `/DumpDBCfgList -Extension Расширение2` | `Расширение2`, `rc=0`; несуществующее имя — `rc=1`, «…расширение конфигурации с указанным именем не найдено: НетТакого» | — | 2,9 с |
| пакетный Конфигуратор | `/DumpDBCfgList` без ключей | `rc=1`, «Ошибка в параметрах командной строки.» | — | 2,8 с |
| `ibcmd` | `ibcmd config extension list --db-path=<ib>` (и синоним `ibcmd extension list`) | блоки «ключ : значение» на stdout: `name : "Расширение1"`, `active`, `purpose`, `safe-mode`, `scope`, `hash-sum` и др. | `active : no` | 5,4 с |
| `ibcmd` | `ibcmd config extension info --name=<имя>` | тот же блок для одного расширения | — | 5,3 с |
| агент Конфигуратора | `config extensions properties get --all-extensions` | JSON: `type: "success"`, в `body` объекты `type: "extension-properties"` с `name`, `active` (bool), `purpose`, `hash-sum`… | `"active": false` | доли секунды в сессии |
| агент Конфигуратора | `config extensions properties get --extension=Расширение2` | JSON-массив из одного `extension-properties` **без** обёртки `success` | — | — |

В базе без расширений `/DumpDBCfgList -AllExtensions` даёт `rc=0` и пустой `/Out`. Команды
`list` у агента нет: список отдаёт `properties get --all-extensions`. `hash-sum` у `ibcmd` и у
агента совпал побайтно.

### Выгрузка каждого расширения

| Вызов | Результат |
| --- | --- |
| `/DumpConfigToFiles <W>/ext_all -AllExtensions` | `rc=0`, 3,1 с; `ext_all/Расширение1/`, `ext_all/Расширение2/` — в каждом свой `Configuration.xml` и `ConfigDumpInfo.xml`; выключенное выгружено тоже |
| `ibcmd config export all-extensions --db-path=<ib> <W>/ext_all_ibcmd` | `rc=0`, 5,7 с; та же раскладка, `diff -rq` с выгрузкой Конфигуратора пуст |
| агент: `config dump-config-to-files --dir=ext_agent --all-extensions` | та же раскладка под `<AgentBaseDir>/0/ext_agent`, `diff -rq` с `ext_all` пуст |
| `/DumpConfigToFiles <W>/ext_one -Extension Расширение2` | `rc=0`; файлы расширения прямо в `ext_one/`, совпадают с `ext_all/Расширение2/` |
| `/DumpConfigToFiles <W>/main_only` (без ключей расширений) | только основная конфигурация, расширений в выгрузке нет |
| `/DumpConfigToFiles <W>/ext_all -AllExtensions -update [-getChanges …]` | `rc=1`, «Не удалось найти файл версий - <W>/ext_all/ConfigDumpInfo.xml.» — файл версий ищется в корне, а не в подкаталогах |
| `/DumpConfigToFiles <W>/ext_one -Extension Расширение2 -update -getChanges <ch>` | `rc=0`, пустой список (BOM) |

Имя подкаталога равно `Name` расширения. Признака активности в выгрузке нет: это свойство базы,
а не конфигурации расширения.

```text
1cv8 DESIGNER /F <W>/ib2 /DisableStartupDialogs /DisableStartupMessages /LoadConfigFromFiles <W>/src_ext1 -Extension Расширение1 /UpdateDBCfg /Out …
1cv8 DESIGNER /F <W>/ib2 … /DumpDBCfgList -AllExtensions /Out …
1cv8 DESIGNER /F <W>/ib2 … /DumpDBCfgList -Extension Расширение2 /Out …
1cv8 DESIGNER /F <W>/ib2 … /DumpConfigToFiles <W>/ext_all -AllExtensions /Out …
1cv8 DESIGNER /F <W>/ib2 … /DumpConfigToFiles <W>/ext_one -Extension Расширение2 /Out …
ibcmd config extension list --db-path=<W>/ib2
ibcmd config extension update --db-path=<W>/ib2 --name=Расширение2 --active=no
ibcmd config export all-extensions --db-path=<W>/ib2 <W>/ext_all_ibcmd
1cv8 DESIGNER /F <W>/ib2 /AgentMode /AgentListenAddress 127.0.0.1 /AgentPort 15731 /AgentBaseDir <W>/agentbase /AgentSSHHostKeyAuto
ssh -T -l '' -p 15731 127.0.0.1   # SSH_ASKPASS с пустым паролем; команды: options set --output-format=json; common connect-ib; config extensions properties get --all-extensions; config dump-config-to-files --dir=ext_agent --all-extensions
```

Агент поднялся за ~4 с; ответ пришёл после `connect-ib`; остановлен командой `common shutdown`.

### Вывод для потребителей

- **`pull --all` (#344).** Список с `Name` отдают все три исполнителя: `/DumpDBCfgList -AllExtensions`,
  `ibcmd config extension list` и агент `config extensions properties get --all-extensions`.
  Активность видна только у `ibcmd` и агента; у пакетного Конфигуратора — одни имена.
  Каждое расширение выгружается в свой каталог с `Configuration.xml` одним вызовом
  `-AllExtensions` (`ibcmd config export all-extensions`, агент `--all-extensions`). Имя
  подкаталога — `Name`, раскладка у трёх исполнителей побайтно одинакова. Выключенное расширение
  выгружается наравне с включённым. Инкрементальной выгрузки по `-AllExtensions` нет:
  `-update` ищет `ConfigDumpInfo.xml` в корне и отказывает с `rc=1`. Для `-update` каждое
  расширение выгружается отдельным вызовом `-Extension <Name>` в свой каталог.
- **«Расширение без проекта» в `status --deep` (#216).** Множество имён из любого из трёх
  вызовов сравнивается с `Name` расширений, объявленных в проекте. Пакетному Конфигуратору для
  этого хватает `/DumpDBCfgList -AllExtensions` (одно имя на строку, без прозы). Если в строке
  нужна активность, источник — `ibcmd config extension list` (поле `active: yes|no`) или агент.

## Пакетный список расширений на кластере

Замер 06.11.2026. Задача [#428](https://github.com/IngvarConsulting/v8-runner-rust/issues/428).
Windows, клиент и кластер 8.3.27.2074, MS SQL Server 2022. Копия файловой демобазы
`DemoTrd` перенесена через `/DumpIB` и `/RestoreIB` в отдельную кластерную ИБ с
запрещёнными регламентными заданиями. Тестовое расширение `Проба428` без собственных
объектов загружено из XML. Все вызовы выполнялись через
`1cv8 DESIGNER /S <хост:порт\ИБ> /N Администратор /DisableStartupDialogs /DisableStartupMessages /L ru <команда> /Out <файл>`.

| Операция | Вызов и результат |
| --- | --- |
| `list` | После загрузки, до применения: `/DumpDBCfgList -AllExtensions`, `rc=0`, 22,5 с. В `/Out` 18 байт, UTF-8 BOM, `Проба428`, CRLF. После удаления: `rc=0`, 24,5 с, только BOM. |
| `info` | `/DumpDBCfgList -Extension Проба428`: `rc=0`, 23,6 с, те же 18 байт. Для `НетТакого428`: `rc=1`, 26,7 с, сообщение об отсутствии. Назначение, активность, безопасный режим и защита от опасных действий в ответе отсутствуют. |
| `create` | `/LoadConfigFromFiles <XML> -Extension Проба428` создал отсутствующее расширение, `rc=0`, 31,9 с. Этот вызов требует исходники. Вызов создания по имени, префиксу, синониму и назначению без исходников не найден в пакетном интерфейсе 8.3.27. |
| `delete` | `/DeleteCfg -Extension Проба428`: `rc=0`, 26,4 с. Последующий список пуст. Удалено неприменённое расширение без собственных объектов. Защита от удаления активного расширения с данными на кластере не подтверждена. В [замере файловой базы](#переименование-расширения) этот вызов удалил такое расширение вместе с данными. |
| `activate` и свойства | В пакетном интерфейсе 8.3.27 не найдено вызовов для изменения активности, безопасного режима или защиты от опасных действий экземпляра. `/UpdateDBCfg -Extension Проба428` применяет конфигурацию расширения. В этом замере применение отказало с `rc=101` из-за отличий контролируемых свойств «Основной язык» и «Режим совместимости интерфейса». |

Для раннера подтверждён пакетный `list` с именами. Список пригоден и для проверки
наличия перед `upload .cfe`, включая загруженное, ещё не применённое расширение.
Остальные операции семейства на кластере выполняет агент.

## Сборка пакета из XML через `ibcmd config import --out`

Замер 06.10.2026. Задача: [#182](https://github.com/IngvarConsulting/v8-runner-rust/issues/182). Платформа 8.3.27.2074, macOS.

Вход — фикстуры `tests/fixtures/designer/configuration` (51 файл) и
`tests/fixtures/designer/extension` (расширение `Расширение1`). `$W` — рабочий каталог замера.

**Имя команды и ключа.** В 8.3.27 команда — `ibcmd config import`, ключ — `--out=<file> | -o <file>`
(«Путь к файлу для записи импортируемой конфигурации»), рядом `--extension=<name> | -e`.
Аргумент — каталог или архив с XML.

**Без базы команда не работает.** Ей нужна существующая файловая база; ни один ключ её не
заменяет:

| вызов | rc | ответ |
| --- | --- | --- |
| без `--db-path`, без `--data` | 255 | «Отсутствует файл базы данных '~/.1cv82/1C/1Cv82/standalone-server/db-data/1Cv8.1CD'» |
| `--db-path=<пустой каталог>` | 255 | «Отсутствует файл базы данных '<каталог>/1Cv8.1CD'»; в каталоге остаётся `1Cv8.cgr.cfl` |
| `--db-path=<несуществующий каталог>` | 255 | то же; каталог **создаётся** с `1Cv8.cgr.cfl` внутри |
| `--data=<пустой каталог>` | 255 | «Отсутствует файл базы данных '<data>/db-data/1Cv8.1CD'»; в `<data>` появляются `db-data ipc-data perf-data temp users-data` |
| `--db-path=<пустая база из ibcmd infobase create>` | 0 | пакет записан |

**С `--out` база не меняется.** На пустой базе `sha1` файла `1Cv8.1CD` до и после импорта
совпал, `config generation-id` остался нулевым. Годится и база с уже загруженной
конфигурацией — пакет собирается из XML, а не из базы. **Без `--out` та же команда
загружает XML в базу** (`rc=0`, `generation-id` стал ненулевым): опечатка в ключе
превращает сборку в загрузку.

**Расширение собирается тем же вызовом.** Тип пакета берётся из XML, а не из ключа:

| вход | `--extension` | rc | размер | содержимое после загрузки в базу |
| --- | --- | --- | --- | --- |
| конфигурация | нет | 0 | 116 076 | конфигурация |
| конфигурация | `X` | 0 | 116 080 | та же конфигурация (`diff -rq` отличается только `configVersion` в `ConfigDumpInfo.xml`) |
| расширение | `Расширение1` | 0 | 6 824 | расширение `Расширение1` |
| расширение | нет | 0 | 6 824 | то же, `diff -rq` пуст |
| расширение | `Другое` | 0 | 6 824 | то же, имя внутри — `Расширение1`, `diff -rq` пуст |

**Пакет не детерминирован.** Два импорта одного XML дают разные байты (`cmp -l`: 36 775
различий у `.cf`, 3 271 у `.cfe`), размер плавает на единицы байт. Поэтому сравнение с
Конфигуратором — только через выгрузку.

**С Конфигуратором совпадает по содержимому, не по байтам.**

| пакет | `ibcmd config import --out` | Конфигуратор `/LoadConfigFromFiles` + `/DumpCfg` |
| --- | --- | --- |
| `.cf` | 116 076 байт | 114 995 байт |
| `.cfe` | 6 824 байт | 6 164 байт |

Каждый пакет загружен `/LoadCfg` (расширение — `/LoadCfg … -Extension Расширение1` в базу
с конфигурацией) в чистую базу и выгружен `/DumpConfigToFiles`. Выгрузки `.cf`:
`diff -rq` отличает только `ConfigDumpInfo.xml`, и после удаления атрибутов
`configVersion` он совпадает; остальные 50 файлов равны. Выгрузки `.cfe`: `diff -rq` пуст.

**Коды выхода.**

| случай | rc | текст |
| --- | --- | --- |
| успех | 0 | `[INFO] Импорт конфигурации из XML успешно завершен` |
| нет базы | 255 | «Отсутствует файл базы данных …» |
| каталог для `--out` не существует | 255 | `[ERROR] … Файл не обнаружен '<out>'. 2(0x00000002): No such file or directory`; файла нет |
| входного каталога нет | 255 | `[ERROR] … Файл не обнаружен '<path>'` |
| битый `Configuration.xml` | 255 | `[ERROR] … Ошибка разбора XML: … Document is empty`; файла нет |
| `--out` на существующий файл | 0 | файл перезаписан без вопроса |
| вход — ZIP с XML | 0 | пакет собран |
| занят каталог данных сервера | 254 | «Ошибка блокировки каталога данных сервера. Рабочий каталог заблокирован процессом: N» |
| занята база (`--data` разные, `--db-path` один) | 255 | «Ошибка исключительной блокировки информационной базы.» |

**Блокировка — на каталоге данных, а не на базе.** Два параллельных `config import` с
умолчательным `--data` конфликтуют (`rc=254`), даже если `--db-path` разные. С разными
`--data` и разными `--db-path` оба проходят. С разными `--data` и одной базой второй
получает `rc=255`. Время: создание базы `ibcmd infobase create` ~5 с, импорт ~5 с
(`.cfe` — 5–8 с).

**Снятый процесс блокировку не оставляет.** Замер 06.11.2026, Windows, 8.3.24.1819 и
8.3.27.2342, ответы одинаковы. Пока `ibcmd infobase --data <d> --db-path <ib> config export
<dir>` работает, второй запуск с тем же `--data` получает отказ по блокировке. После
`taskkill /F /T` следующий `config generation-id` с тем же `--data` проходит, `rc=0`; в
каталоге остались `ipc-data`, `perf-data`, `temp`, `users-data`, удалять их не понадобилось.
На Unix не мерено.

Код выхода отказа по блокировке на Windows процесс сообщает как −2, это 254 в младшем байте.
Git Bash показывает вместо него 127: коды `ibcmd` снимают не через него.

```text
ibcmd config import --out=$W/out182/a1.cf $W/xml_cf                                   # rc=255
ibcmd config import --db-path=$W/e_empty --out=$W/out182/a2.cf $W/xml_cf              # rc=255
ibcmd config import --db-path=$W/e_none --out=$W/out182/a3.cf $W/xml_cf               # rc=255
ibcmd config import --data=$W/d_data --out=$W/out182/a4.cf $W/xml_cf                  # rc=255
ibcmd infobase create --db-path=$W/ib_tmp                                             # rc=0
ibcmd config import --db-path=$W/ib_tmp --out=$W/out182/b1.cf $W/xml_cf               # rc=0
ibcmd config import --db-path=$W/ib_tmp --extension=Расширение1 --out=$W/out182/c1.cfe $W/xml_cfe  # rc=0
ibcmd config import --db-path=$W/ib_tmp --out=$W/out182/c2.cfe $W/xml_cfe             # rc=0
ibcmd config import --db-path=$W/ib_tmp --out=$W/out182/g7.cf $W/xml_cf.zip           # rc=0
ibcmd config import --db-path=$W/ib_tmp $W/xml_cf                                     # rc=0, загрузил в базу
1cv8 DESIGNER /F $W/ib_d /DisableStartupDialogs /LoadConfigFromFiles $W/xml_cf /Out …  # rc=0
1cv8 DESIGNER /F $W/ib_d /DisableStartupDialogs /DumpCfg $W/d182/designer.cf /Out …     # rc=0
1cv8 DESIGNER /F $W/ib_d /DisableStartupDialogs /LoadConfigFromFiles $W/xml_cfe -Extension Расширение1 /Out …  # rc=0
1cv8 DESIGNER /F $W/ib_d /DisableStartupDialogs /DumpCfg $W/d182/designer.cfe -Extension Расширение1 /Out …     # rc=0
1cv8 DESIGNER /F $W/x_ib /DisableStartupDialogs /LoadCfg $W/out182/b1.cf /Out …        # rc=0
1cv8 DESIGNER /F $W/x_ib /DisableStartupDialogs /DumpConfigToFiles $W/dump_cf_ib /Out …  # rc=0
```

**Вывод для потребителей.** `ibcmd config import --out` собирает и `.cf`, и `.cfe` с тем же
содержимым, что Конфигуратор, без Конфигуратора и без изменения базы, но **без базы не
работает**: ему нужна существующая файловая база, хоть пустая. Значит, в `make` без базы
(#207) и в `convert` XML → пакет (#236) `ibcmd` входит только с выброшенной базой,
которую раннер создаёт сам (`ibcmd infobase create`, ~5 с) в своём временном каталоге,
со своим `--data`, чтобы не упереться в блокировку каталога данных у параллельных
вызовов. `--extension` для типа пакета не нужен и имя в пакет не попадает. Вызов
обязан всегда нести `--out`: без него та же команда пишет в базу. Пакет не
детерминирован, поэтому кэш или «не изменилось» по байтам пакета невозможны. Этот пакет
— обычный `.cf`, не файл поставки: `/UpdateCfg` его не принимает (см. следующий раздел).

## Обновление конфигурации на поддержке через `/UpdateCfg`

Замер 06.10.2026. Задача: [#190](https://github.com/IngvarConsulting/v8-runner-rust/issues/190). Платформа 8.3.27.2074, macOS.

**Подготовка.** `v1` — фикстура `configuration` с `Vendor=ТестПоставщик`,
`Version=1.0.0.1`. `v2` — то же, `Version=1.0.0.2`, плюс функция `ВерсияПоставщика` в
`ОбщийМодуль1` и реквизит `РеквизитВ2` у `Справочник1`. Пакеты:

- `v1.cf`, `v2.cf` — обычные, `ibcmd config import --out`;
- `v2_dumpcfg.cf` — обычный, `/DumpCfg` Конфигуратора;
- `v1_dist.cf`, `v2_dist.cf`, `v2.cfu` — файлы поставки, `/CreateDistributionFiles` из баз
  с `v1`/`v2` (`-cfufile v2.cfu -f v1_dist.cf`). Команда требует обновлённой конфигурации
  БД: без `/UpdateDBCfg` — `rc=1`, «Для создания файлов требуется обновить конфигурацию
  базы данных».

Признак поддержки — файл `Ext/ParentConfigurations.bin` в выгрузке `/DumpConfigToFiles`.
Состояние конфигурации БД — `/DumpDBCfg`, загрузка в чистую базу и выгрузка в XML.

**Как поставить базу на поддержку.**

| способ | rc | поддержка |
| --- | --- | --- |
| `/LoadCfg v1.cf` (обычный) в пустую базу | 0 | нет |
| `/LoadCfg v1_dist.cf` (поставка) в пустую базу | 0 | **да**, правила «не редактируется» |
| `/MergeCfg v1.cf -Settings … -EnableSupport` (обычный; пустая база или база с `v1`; любые `ConfigurationsRelation` и `SupportRules`) | 1 | «Возможность объединения с постановкой на поддержку отсутствует» |
| `/MergeCfg v1_dist.cf -Settings … -EnableSupport` (поставка; пустая база или база с `v1`) | 0 | **да**, правила из `SupportRules` файла настроек |

Поддержку даёт только файл поставки; тип пакета решает, правила — нет.

**Формат `-Settings`.** Схема лежит в `frntend_root.res` платформы: пространство
`http://v8.1c.ru/8.3/config/merge/settings`, корень `Settings` с обязательным атрибутом
`version`, внутри `Parameters` (`ConfigurationsRelation`,
`AllowMainConfigurationObjectDeletion`, …), `SupportRules`, `Conformities`, `Objects`
(`Configuration`/`Object` с `MergeRule` из `DoNotMerge`, `GetFromSecondConfiguration`,
`MergePrioritizingMainConfiguration`, `MergePrioritizingSecondConfiguration`,
`MergeWithExternalTool`). Замер шёл на файле:

```xml
<Settings xmlns="http://v8.1c.ru/8.3/config/merge/settings" version="1.2" platformVersion="8.3.27">
	<Parameters>
		<ConfigurationsRelation>SecondConfigurationIsDescendantOfMainConfiguration</ConfigurationsRelation>
		<AllowMainConfigurationObjectDeletion>true</AllowMainConfigurationObjectDeletion>
	</Parameters>
	<Objects>
		<Configuration><MergeRule>GetFromSecondConfiguration</MergeRule></Configuration>
	</Objects>
</Settings>
```

Раннер этот файл не формирует: для `/MergeCfg` он передаёт путь, данный пользователем
(`upload --mode combine --settings`).

**Что принимает `/UpdateCfg`.** Время каждого вызова ~3 с.

| база | файл | `-Settings` | rc | текст `/Out` | основная конфигурация |
| --- | --- | --- | --- | --- | --- |
| без поддержки | `v2.cf` | нет / есть | 1 | «Файл не содержит доступных обновлений» | без изменений |
| без поддержки | `v2_dist.cf` | есть | 1 | то же | без изменений |
| без поддержки | `v2.cfu` | есть | 1 | то же | без изменений |
| на поддержке | `v2.cf` (ibcmd) | есть | 1 | то же | без изменений |
| на поддержке | `v2_dumpcfg.cf` (Конфигуратор) | есть | 1 | то же | без изменений |
| на поддержке | `v2_dist.cf` | нет | 0 | «Обновление конфигурации успешно завершено» | `1.0.0.2` |
| на поддержке | `v2_dist.cf` | есть | 0 | то же | `1.0.0.2` |
| на поддержке | `v2.cfu` | нет / есть | 0 | то же | `1.0.0.2` |
| база с расширением | `.cfe` (`v2` расширения) | есть, с `-Extension` и без | 1 | «Файл не содержит доступных обновлений» | без изменений |

`/UpdateCfg` обновляет только конфигурацию на поддержке и только файлом поставки или
обновления. Обычный `.cf` — тот, что собирает `ibcmd config import` или `/DumpCfg`, —
не принимается даже на поддержке. Для `.cfe` команда не работает; то же расширение
`/MergeCfg ext2.cfe -Settings … -Extension Расширение1` обновляет (`rc=0`, версия
расширения стала `2.0`).

**`-Settings` читается только при конфликте.** Если в базе нет собственных изменений
(правила «не редактируется»), файл настроек не читается вовсе: несуществующий путь,
файл `garbage` и `MergeRule=DoNotMerge` — все `rc=0` и обновление до `1.0.0.2`. Локальная
правка модуля в такой базе (через `/LoadConfigFromFiles`) при обновлении молча теряется,
с любыми настройками.

База на поддержке с правилами «редактируется с сохранением поддержки» (`/MergeCfg
v1_dist.cf -EnableSupport`) и локальной процедурой в `ОбщийМодуль1`:

| `-Settings` | rc | текст `/Out` | версия | функция поставщика | локальная процедура |
| --- | --- | --- | --- | --- | --- |
| нет | 1 | «Невозможно выполнение обновления конфигурации в командном режиме» | 1.0.0.1 | нет | есть |
| `GetFromSecondConfiguration` | 0 | «Обновление конфигурации успешно завершено» | 1.0.0.2 | есть | **потеряна** |
| `MergePrioritizingMainConfiguration` | 0 | то же | 1.0.0.2 | есть | есть |
| `DoNotMerge` | 0 | то же | **1.0.0.1** | нет | есть |
| `garbage` | 1 | «Ошибка разбора XML: … Document is empty …» + «Невозможно выполнение обновления конфигурации в командном режиме» | 1.0.0.1 | нет | есть |
| несуществующий файл | 1 | «Файл не обнаружен '<путь>'. 2(0x00000002) …» + то же | 1.0.0.1 | нет | есть |

При `DoNotMerge` — `rc=0` и «успешно завершено», а конфигурация не изменилась: код выхода
не говорит, что обновление применилось.

**После `/UpdateCfg` нужен `/UpdateDBCfg`.** Во всех успешных случаях конфигурация БД
(`/DumpDBCfg`) осталась `1.0.0.1` без реквизита и функции. Отдельный `/UpdateDBCfg`
следом — `rc=0`, «Объект изменен: Справочник.Справочник1», конфигурация БД стала
`1.0.0.2`. В одном запуске `/UpdateCfg … -Settings … /UpdateDBCfg` — `rc=0`, в `/Out` оба
сообщения, конфигурация БД `1.0.0.2`. Своего ключа `-UpdateDBCfg` у `/UpdateCfg` в
справке нет. `-force`, `-IncludeObjectsByUnresolvedRefs`, `-ClearUnresolvedRefs`,
`-DumpListOfTwiceChangedProperties` не мерились.

```text
1cv8 DESIGNER /F $W/C /DisableStartupDialogs /LoadCfg $W/u190/v1_dist.cf /Out …                       # rc=0, на поддержке
1cv8 DESIGNER /F $W/E /DisableStartupDialogs /MergeCfg $W/u190/v1_dist.cf -Settings $W/u190/esE_SecondConfigurationIsDescendantOfMainConfiguration.xml -EnableSupport /Out …  # rc=0
1cv8 DESIGNER /F $W/S /DisableStartupDialogs /MergeCfg $W/u190/v1.cf -Settings $W/u190/settings_enable_support.xml -EnableSupport /Out …  # rc=1
1cv8 DESIGNER /F $W/V2 /DisableStartupDialogs /CreateDistributionFiles -cffile $W/u190/v2_dist.cf -cfufile $W/u190/v2.cfu -f $W/u190/v1_dist.cf /Out …  # rc=0
1cv8 DESIGNER /F $W/AA /DisableStartupDialogs /UpdateCfg $W/u190/v2_dist.cf -Settings $W/u190/settings.xml /Out …  # rc=1, без поддержки
1cv8 DESIGNER /F $W/U3 /DisableStartupDialogs /UpdateCfg $W/u190/v2.cf -Settings $W/u190/settings.xml /Out …       # rc=1, обычный cf
1cv8 DESIGNER /F $W/U1 /DisableStartupDialogs /UpdateCfg $W/u190/v2_dist.cf /Out …                                   # rc=0
1cv8 DESIGNER /F $W/U4 /DisableStartupDialogs /UpdateCfg $W/u190/v2.cfu -Settings $W/u190/settings.xml /Out …       # rc=0
1cv8 DESIGNER /F $W/EU1 /DisableStartupDialogs /UpdateCfg $W/u190/v2_dist.cf /Out …                                  # rc=1, конфликт
1cv8 DESIGNER /F $W/EU5 /DisableStartupDialogs /UpdateCfg $W/u190/v2_dist.cf -Settings $W/u190/settings_merge_main.xml /Out …  # rc=0
1cv8 DESIGNER /F $W/U10 /DisableStartupDialogs /UpdateCfg $W/u190/v2_dist.cf -Settings $W/u190/settings.xml /UpdateDBCfg /Out …  # rc=0
1cv8 DESIGNER /F $W/X /DisableStartupDialogs /UpdateCfg $W/u190/ext2.cfe -Settings $W/u190/settings.xml -Extension Расширение1 /Out …  # rc=1
1cv8 DESIGNER /F $W/X /DisableStartupDialogs /MergeCfg $W/u190/ext2.cfe -Settings $W/u190/settings.xml -Extension Расширение1 /Out …    # rc=0
```

**Вывод для потребителей (#196).** `upload --mode update` — это
`/UpdateCfg <файл> -Settings <файл>` и только для основной конфигурации, стоящей на
поддержке; входом годится файл поставки `.cf` (`/CreateDistributionFiles -cffile`) или
обновления `.cfu`, а не `.cf` из `make`/`ibcmd config import`/`/DumpCfg`. Для `.cfe`
режим `update` отказывать до запуска платформы: путь расширения — `/MergeCfg … -Extension`.
`-Settings` делать обязательным: без него обновление базы с собственными изменениями
отказывает (`rc=1`), а при отсутствии конфликтов файл не читается и вреда не приносит;
битый или отсутствующий файл обнаруживается платформой только при конфликте, поэтому
существование и разбор файла раннер проверяет сам. `rc=0` не доказывает, что
обновление применилось (`DoNotMerge`), — подтверждать по версии конфигурации или
идентификатору поколения до и после. Отказ «Файл не содержит доступных обновлений»
(`rc=1`) означает и «база не на поддержке», и «файл не поставка» — различить их по коду
нельзя. После `/UpdateCfg` конфигурация БД не обновлена: нужен `/UpdateDBCfg`, его можно
дописать в тот же запуск Конфигуратора.

**Подтверждение версии на Windows (06.11.2026, 8.3.27.2074, #196).** На отдельной
файловой копии с тестовой конфигурацией на поддержке и локальной правкой
`/DumpConfigToFiles <новый каталог> -partial -listFile <список>` со строкой
`Configuration` выгрузил корневой `Configuration.xml`. Версия рабочей конфигурации
лежит в `MetaDataObject/Configuration/Properties/Version`. Атрибут `version` корня
относится к формату выгрузки.

- `/UpdateCfg v2.cfu -Settings do-not-merge.xml` вернул 0. Выборочная выгрузка до и
  после показала `1.0.0.1`. Раннер вернул 4 и пропустил `/UpdateDBCfg`.
- С `MergePrioritizingMainConfiguration` и `v2.cfu` или `v2-dist.cf` версия стала
  `1.0.0.2`. После вызова `/UpdateDBCfg` раннером для `.cfu` хеши `/DumpCfg` и
  `/DumpDBCfg` совпали.
- Обычный `.cf` от `/DumpCfg` вернул 1 на исходной базе на поддержке, версия осталась
  `1.0.0.1`.

**Поставка БСП на файловой базе (11.11.2026, 8.5.1.1529, #196).** Поставка `1Cv8.cf`
БСП 3.2.1.569 и 3.2.2.159 из каталога шаблонов. На 8.3.27.2342 `/LoadCfg` поставки 3.2.1
вернул 1: «Для работы с конфигурацией необходима версия платформы не меньше, чем 8.5.1».
Дальше всё на 8.5.1.1529.

- `CREATEINFOBASE File=<ib>`, затем `/LoadCfg <3.2.1.569>.cf /UpdateDBCfg -Dynamic-` — `rc=0`,
  ~20 с. Выборочная выгрузка `Configuration` дала `Ext/ParentConfigurations.bin` и
  `Version` `3.2.1.569`: поставка, загруженная в пустую базу, ставит её на поддержку.
- `upload <3.2.2.159>.cf --mode update --settings prefer-main.xml --dry-run` — 0,
  `provider_dispatched: false`, `artifact_type: configuration_cf`; в превью `/N ***`,
  `/P ***`, путь `--settings` и каталог приватной копии `build/temp`.
- Тот же `upload` без `--dry-run` — 0, ~25 с, `3.2.1.569 → 3.2.2.159`, `applied: true`,
  `update_db_cfg_ran: true`. Командные строки процессов: `/UpdateCfg … -Settings
  build/temp/upload-settings-<uuid>/settings.xml`, выгрузка версии `-partial -listFile`,
  `/UpdateDBCfg -Dynamic-`. Временные каталоги после команды удалены.
- Повтор той же поставки на обновлённой базе: `/UpdateCfg` вернул 1, «Файл не содержит
  доступных обновлений»; раннер — 4, `artifact_load_failed`, `applied: false`,
  `update_db_cfg_ran: false`, ~4 с. Ветку «версия прежняя» повтор не даёт: платформа
  отказывает раньше.

## Прямой шлюз автономного сервера

Замер 06.10.2026. Задача: [#178](https://github.com/IngvarConsulting/v8-runner-rust/issues/178). Платформа 8.3.27.2074, macOS.

**Прямой шлюз включён по умолчанию.** `ibsrv` без `--enable-direct-gate` слушает основной
порт прямого соединения и первые порты диапазона; выключает его `--disable-direct-gate`.
Основной порт задаёт `--direct-regport` (по умолчанию 1541), диапазон —
`--direct-range` (по умолчанию `1560:1591`). Ключа адреса у прямого шлюза нет: при
`--direct-regport=18341 --direct-range=18360:18391` сервер слушает `*:18341`, `*:18360`,
`*:18361` на всех интерфейсах (IPv4 и IPv6), хотя HTTP (`--http-address`, по умолчанию
`localhost`) и SSH (`--ssh-address`, по умолчанию `127.0.0.1`) слушают только локальный
адрес. Клиент приходит на основной порт, а данные идут через порт диапазона
(`[::1]:…->[::1]:18360` у тонкого клиента).

**SSH-шлюз тоже включён по умолчанию**, и без ключа хоста сервер не стартует:
`[FATAL] Приватный ключ хоста не найден или поврежден: ~/.ssh/id_rsa`. Ключ задаёт
`--ssh-host-key` (замер: RSA 2048 в PEM).

**Конфигуратор принимает обе формы строки.** `/S "host:port\имя"` и
`/IBConnectionString "Srvr=host:port;Ref=имя;"` дают один результат. Без порта
Конфигуратор идёт на 1541 — порт по умолчанию у клиента совпадает с `--direct-regport`.
Порт из диапазона вместо основного не годится.

**`Ref` — это `--name`, без учёта регистра; идентификатор базы не принимается.**
`Ref=TESTIB` при `--name=testib` подключается. `Ref=<uuid базы>` при заданном `--name`
отвечает «не обнаружена». Без `--name` имя базы — `DefAlias` (и `defalias`), а не
«строковое представление идентификатора», как пишет `ibsrv --help`: при
`--id=11111111-2222-3333-4444-555555555555` строки `Ref=<этот uuid>`, `Ref={<uuid>}`,
`Ref=default` отвечают «не обнаружена». Тем же именем называется приглашение SSH-шлюза
(`@DefAlias>`; при `--name=testib` — `@testib>`). При заданном `--name` имя `DefAlias` не
принимается.

| Строка подключения Конфигуратора | Код | Время | Текст `/Out` |
| --- | --- | --- | --- |
| `/S "127.0.0.1:18341\testib"` | 0 | 4,1 с | (пусто у `/DumpConfigToFiles`; 51 файл, как у исходника) |
| `/IBConnectionString "Srvr=127.0.0.1:18341;Ref=testib;"` | 0 | 4,2 с | `Сохранение конфигурации успешно завершено` |
| `/S "localhost:18341\testib"` | 0 | 4,3 с | то же |
| `Srvr=127.0.0.1:18341;Ref=TESTIB;` | 0 | 4,4 с | то же |
| `/S "127.0.0.1:18341\wrongname"` (неверное имя) | 1 | 4,1 с | `Информационная база не обнаружена!` |
| `Srvr=127.0.0.1:18341;Ref=<uuid базы>;` при `--name=testib` | 1 | 4,5 с | `Информационная база не обнаружена!` |
| `Srvr=127.0.0.1:18341;Ref=;` | 1 | — | `Неопределена информационная база` |
| `/S "127.0.0.1:18342\testib"` (неверный порт, никто не слушает) | 1 | 33,9 с | `Ошибка при выполнении операции с информационной базой` / `server_addr=tcp://127.0.0.1:18342 descr=127.0.0.1:18342:61(0x0000003D): Connection refused;` / `line=1066 file=src/rtrsrvc/src/DataExchangeTcpClientImpl.cpp` |
| `/S "127.0.0.1\testib"` (без порта, на 1541 никого) | 1 | 33,8 с | то же с `tcp://127.0.0.1:1541` |
| `Srvr=127.0.0.1:18360;Ref=testib;` (порт диапазона) | 1 | 4,3 с | `Сервер 1С:Предприятия не обнаружен` / `Адрес 'tcp://127.0.0.1:18360' не является адресом кластера серверов 1С:Предприятия` |
| сервер без `--name`: `Ref=DefAlias` / `Ref=defalias` | 0 | ~4 с | `Сохранение конфигурации успешно завершено` |

Отказ по недоступному порту приходит только через ~34 с: Конфигуратор повторяет попытки.
Порт по умолчанию доказывает строка с `tcp://127.0.0.1:1541` выше: собственный сервер на
1541 в замере не поднимался.

**Тонкий клиент подключается по обеим формам, но `Ref` не проверяет.** `1cv8c ENTERPRISE`
с `/S "127.0.0.1:18341\testib"` и с `/IBConnectionString "Srvr=127.0.0.1:18341;Ref=testib;"`
открывает сеанс (`app-id: 1CV8C` в `ibcmd session list`) через ~20 с и остаётся в GUI —
процесс снимался по таймауту (код 142, SIGALRM), `/Out` пуст. **С неверным именем
(`/S "127.0.0.1:18341\wrongname"`, `Ref=wrongname`) тонкий клиент тоже открыл сеанс в той
же базе** (`infobase: ebc9cce7-…`, единственная база сервера): там, где Конфигуратор
отказывает, тонкий клиент подключается. С неверным портом тонкий клиент сам завершается
кодом 1 через 30 с, в `/Out` — та же строка `server_addr=tcp://127.0.0.1:18342 …
Connection refused;`. Сеанс убитого клиента остаётся в списке сервера, пока его не
завершат (`ibcmd session terminate`).

```sh
P=/opt/1cv8/8.3.27.2074
$P/ibcmd infobase create --data=$B/ibcmd-data --db-path=$B/ib1 --import=$B/src_cfg --apply --force
ssh-keygen -t rsa -b 2048 -m PEM -N "" -f $B/hostkey
$P/ibsrv --data=$B/srv1 --db-path=$B/ib1 --name=testib --http-port=18314 \
  --direct-regport=18341 --direct-range=18360:18391 --ssh-port=18343 --ssh-host-key=$B/hostkey
$P/ibsrv --data=$B/srv2 --db-path=$B/ib2 --id=11111111-2222-3333-4444-555555555555 --http-port=18315 \
  --direct-regport=18351 --direct-range=18392:18399 --ssh-port=18353 --ssh-host-key=$B/hostkey
lsof -nP -a -p <pid ibsrv> -iTCP -sTCP:LISTEN
$P/1cv8 DESIGNER /S "127.0.0.1:18341\testib" /DisableStartupDialogs /DisableStartupMessages /DumpConfigToFiles $B/dump1 /Out $B/out.txt
$P/1cv8 DESIGNER /IBConnectionString "Srvr=127.0.0.1:18341;Ref=testib;" /DisableStartupDialogs /DisableStartupMessages /DumpDBCfg $B/d5.cf /Out $B/out.txt
$P/1cv8c ENTERPRISE /S "127.0.0.1:18341\testib" /DisableStartupDialogs /DisableStartupMessages /Out $B/c1.out
$P/1cv8c ENTERPRISE /IBConnectionString "Srvr=127.0.0.1:18341;Ref=wrongname;" /DisableStartupDialogs /DisableStartupMessages /Out $B/c6.out
```

**Вывод для потребителей.** Для #205: строка прямого шлюза —
`Srvr=<host>:<--direct-regport>;Ref=<--name>` (или `/S "<host>:<port>\<имя>"`); порт по
умолчанию 1541 и у сервера, и у клиента, поэтому без порта строка указывает на 1541;
порт диапазона в строку не ставится. `Ref` — имя `--name` без учёта регистра; при
сервере без `--name` — `DefAlias`, не идентификатор базы. Ошибку имени даёт только
Конфигуратор (код 1, `Информационная база не обнаружена!`, ~4 с); тонкий клиент имя не
проверяет, поэтому проверять цель тонким клиентом нельзя. Неверный порт — код 1 и
`Connection refused` в `/Out`, но через ~34 с. Для
`INV.CONFIG.A-STANDALONE-TARGET-ACCEPTS-EITHER-GATE-KEY`: оба шлюза включены по
умолчанию и работают одновременно над одной базой (SSH-шлюз и прямой в этом замере
обслуживали одну и ту же базу); строка прямого шлюза однозначно выводится из
`--direct-regport` и `--name`. Отдельно: прямой шлюз слушает все интерфейсы, и
ограничить его адресом ключами `ibsrv` нельзя.

### Интерактивные клиенты с пользователем ИБ (#184)

Замер 17.11.2026, Windows 11, 1С 8.3.27.2074. На отдельной копии DemoAccountingKz
все три команды открыли сеанс с существующим пользователем `Администратор`. Для проверки
`/P` на той же копии создали пользователя `Probe184` с непустым паролем и выключенной
аутентификацией ОС. `ibcmd --pid=<pid-ibsrv> session list` с реквизитами администратора
через stdin вернул 0 и показал новые сеансы `Probe184`:

| Клиент и маршрут | `app-id` | UUID нового сеанса |
| --- | --- | --- |
| Тонкий клиент `/S` | `1CV8C` | `6af539af-37b0-4b59-ad42-89f9ecdb2830` |
| Тонкий клиент `/WS` | `1CV8C` | `e2a1ba3e-c227-4ddd-9832-66242f53221f` |
| Интерактивный Конфигуратор `/S` | `Designer` | `aab8e302-b4ab-4dad-a44a-9f1a7b8c6918` |

```text
ibsrv --data=<каталог-сервера> --db-path=<копия-ИБ> --name=probe184 --http-address=127.0.0.1 --http-port=27414 --http-base=/probe184 --direct-regport=27441 --direct-range=27460:27469 --ssh-port=27443 --ssh-host-key=<ключ-стенда> --schedule-jobs=deny
1cv8c ENTERPRISE /S "127.0.0.1:27441\probe184" /N Probe184 /P <пароль> /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл>
1cv8c ENTERPRISE /WS http://127.0.0.1:27414/probe184 /N Probe184 /P <пароль> /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл>
1cv8 DESIGNER /S "127.0.0.1:27441\probe184" /N Probe184 /P <пароль> /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл>
ibcmd --pid=<pid-ibsrv> session list
```

Успешные сеансы проверяли при открытых окнах клиентов, затем процессы останавливали
извне. С тем же именем и неверным паролем каждый клиент завершился с кодом 1, записал
`Пользователь ИБ не идентифицирован` в `/Out` и не создал новый сеанс пользователя.
Замер подтверждает приём `/N` и `/P` тонким клиентом по `/WS` самого `ibsrv`.

## Пакетный Конфигуратор через прямой шлюз

Замер 06.10.2026. Задача: [#179](https://github.com/IngvarConsulting/v8-runner-rust/issues/179). Платформа 8.3.27.2074, macOS.

Все восемь команд выполняются через прямой шлюз `ibsrv` (оговорка про `/RestoreIB` — в таблице): каждая
занимает ~4 с (запуск Конфигуратора), `ibsrv` после каждой жив. Строка подключения во
всех прогонах — `/S "127.0.0.1:18341\testib" /DisableStartupDialogs
/DisableStartupMessages`. Для проверки исключительной блокировки держался открытый сеанс
тонкого клиента (`1cv8c ENTERPRISE /S "127.0.0.1:18341\testib"`).

| Команда | Код | Время | Результат | Текст `/Out` |
| --- | --- | --- | --- | --- |
| `/DumpConfigToFiles <dir>` | 0 | 4,1 с | 51 файл, столько же, сколько в исходной фикстуре; после загрузки — побайтно равен загруженному каталогу, кроме `ConfigDumpInfo.xml` и концов строк в модуле | пусто |
| `/LoadConfigFromFiles <dir>` | 0 | 5,3 с | основная конфигурация изменена (`DescriptionLength` 25→50, строка в модуле) — подтверждено выгрузкой и `/CompareCfg` | пусто |
| `/CompareCfg -FirstConfigurationType MainConfiguration -SecondConfigurationType DBConfiguration -ReportType Full -IncludeChangedObjects -ReportFormat txt -ReportFile <f>` | 0 | 4,3 с | отчёт (UTF-16LE) называет `ОбщийМодуль1` и `Справочник1`, «Длина наименования» 50/25; после `/UpdateDBCfg` — только легенда | пусто |
| то же с `-ReportType Brief` без `-Include…` | 0 | 4,3 с | отчёт содержит только легенду, хотя различия есть | пусто |
| `/CheckConfig -ConfigLogIntegrity -IncorrectReferences -ThinClient` | 0 | 4,3 с | — | `Ошибок не обнаружено` |
| `/UpdateDBCfg` (без `-SessionTerminate`, открыт сеанс тонкого клиента, нужна реструктуризация) | 1 | 4,3 с | база не изменена, сеанс жив | `Обработка структуры базы данных...` / `Ошибка исключительной блокировки информационной базы.` / `Активные сеансы и соединения:` / `компьютер: <имя>, сеанс начат: 06.10.2026 в 0:48:09, приложение: Тонкий клиент` |
| `/UpdateDBCfg -SessionTerminate force` (тот же сеанс открыт) | 0 | 9,5 с | сеанс тонкого клиента завершён (список сеансов пуст, процесс клиента остался жив), конфигурация БД обновлена | `Обработка структуры базы данных...` / `Сбор служебной информации...` / `Объект изменен: Справочник.Справочник1` / `Принятие изменений...` / `Построение индекса справки...` / `Обновление конфигурации успешно завершено` |
| `/LoadConfigFromFiles <dir> /UpdateDBCfg` (без сеансов) | 0 | 7,3 с | загрузка и обновление одним запуском | как выше |
| `/DumpDBCfg <file.cf>` | 0 | 4,2 с | `.cf` 114 976 байт | `Сохранение конфигурации успешно завершено` |
| `/DumpIB <file.dt>` | 0 | 4,3 с | `.dt` 70 550 байт; `ibsrv` не упал (в отличие от `infobase-tools dump-ib` через SSH-шлюз, задача [#189](https://github.com/IngvarConsulting/v8-runner-rust/issues/189)) | `Выгрузка информационной базы успешно завершена` |
| `/RestoreIB <file.dt>` при открытом сеансе | 1 | 4,4 с | база не изменена | `Ошибка исключительной блокировки информационной базы.` / `Активные сеансы и соединения:` / `компьютер: …, сеанс начат: 06.10.2026 в 0:52:09, приложение: Тонкий клиент` |
| `/RestoreIB <file.dt> -SessionTerminate force` при открытом сеансе | 1 | 4,4 с | ключ не действует: тот же отказ, сеанс жив | то же |
| `/RestoreIB <file.dt>` после `ibcmd session terminate --remote=ssh://…` | 0 | 7,4 с | база вернулась к снимку: `DescriptionLength` 50 вместо загруженного 100, `/DumpDBCfg` побайтно равен снятому до изменения; `ibsrv` жив | `Загрузка информационной базы успешно завершена` |

```sh
P=/opt/1cv8/8.3.27.2074; C=(/S "127.0.0.1:18341\testib" /DisableStartupDialogs /DisableStartupMessages)
$P/1cv8 DESIGNER $C /LoadConfigFromFiles $B/mod_a /Out $B/e1.out
$P/1cv8 DESIGNER $C /CompareCfg -FirstConfigurationType MainConfiguration -SecondConfigurationType DBConfiguration \
  -ReportType Full -IncludeChangedObjects -ReportFormat txt -ReportFile $B/e2b_report.txt /Out $B/e2b.out
$P/1cv8 DESIGNER $C /CheckConfig -ConfigLogIntegrity -IncorrectReferences -ThinClient /Out $B/e3.out
$P/1cv8 DESIGNER $C /UpdateDBCfg /Out $B/e5.out
$P/1cv8 DESIGNER $C /UpdateDBCfg -SessionTerminate force /Out $B/e6.out
$P/1cv8 DESIGNER $C /DumpDBCfg $B/e8.cf /Out $B/e8.out
$P/1cv8 DESIGNER $C /DumpIB $B/e9.dt /Out $B/e9.out
$P/1cv8 DESIGNER $C /RestoreIB $B/e9.dt /Out $B/e11.out
$P/1cv8 DESIGNER $C /RestoreIB $B/e9.dt -SessionTerminate force /Out $B/e12.out
$P/ibcmd session list --pid=<pid ibsrv>
```

**Вывод для потребителей.** Для #205: через прямой шлюз Конфигуратору можно ставить все
восемь операций, и первыми — те, которых у SSH-шлюза нет или которые он делает плохо:
`/CompareCfg` (проба совместимости для `load`), `/CheckConfig` (`syntax`), `/DumpIB` и
`/RestoreIB` (снимок; через SSH-шлюз `dump-ib` ронял `ibsrv`, здесь — нет). Для #211:
`/UpdateDBCfg -SessionTerminate force` через прямой шлюз работает — завершает чужие сеансы
и обновляет базу, без ключа отказывает кодом 1 с текстом об исключительной блокировке.
У `/RestoreIB` ключа `-SessionTerminate` нет (молча игнорируется); перед ним сеансы
нужно завершить отдельно, например `ibcmd session terminate --remote=ssh://…` (см. раздел
о сеансах).

### Поколение, список расширений и опись по прямому шлюзу (#184)

Замер 17.11.2026, Windows 11, 1С 8.3.27.2074. Автономный сервер работал с отдельной
файловой копией DemoAccountingKz с пользователями. Конфигуратор подключался через
`/S "127.0.0.1:27441\probe184"` с реквизитами пользователя ИБ.

| Команда | Код | Результат |
| --- | --- | --- |
| `/GetConfigGenerationID` | 0 | `/Out`: `76cf68b0126837418abc9e878db8df1300000000`, UTF-8 с BOM, CRLF, 45 байт |
| `/GetConfigGenerationID`, неверное имя пользователя | 1 | `/Out`: `Пользователь ИБ не идентифицирован` |
| `/DumpDBCfgList -AllExtensions`, до установки расширения | 0 | `/Out` содержит только BOM, список пуст |
| `/DumpDBCfgList -AllExtensions`, после применения расширения | 0 | `/Out`: `Расширение1`, UTF-8 с BOM и CRLF, 26 байт |
| `/DumpConfigToFiles <dir> -configDumpInfoOnly` | 0 | В новом каталоге только `ConfigDumpInfo.xml` (7 972 384 байта); в `/Out` только BOM |

```text
1cv8 DESIGNER /S "127.0.0.1:27441\probe184" /N Администратор /P <пароль> /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл> /GetConfigGenerationID
1cv8 DESIGNER /S "127.0.0.1:27441\probe184" /N Администратор /P <пароль> /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл> /DumpDBCfgList -AllExtensions
1cv8 DESIGNER /S "127.0.0.1:27441\probe184" /N Администратор /P <пароль> /DisableStartupDialogs /DisableStartupMessages /Out <отдельный-файл> /DumpConfigToFiles <dir> -configDumpInfoOnly
```

Для непустого списка использована копия `tests/fixtures/designer/extension`. В ней
указаны русский язык заимствованной базы (`ExtendedConfigurationObject`
`2c7fb663-11bf-4edc-b036-4e861fef613c`), `TaxiEnableVersion8_2` и `Version8_3_21`.
В той же пакетной форме `/LoadConfigFromFiles <ext> -Extension Расширение1`,
`/UpdateDBCfg -Extension Расширение1` и `/DumpDBCfg <file.cfe> -Extension Расширение1`
вернули 0. Последняя команда подтвердила применение, выгрузив CFE на 6 164 байта.
Непустой список содержит внутреннее имя отдельной строкой в том же формате, что
и [кластерный ответ](#пакетный-список-расширений-на-кластере). Опись основной конфигурации
разобрана как XML `ConfigDumpInfo` в формате `Hierarchical`, версия `2.20`.
После остановки `ibsrv` те же чтения поколения и описи повторены через `/F <копия-ИБ>`
при неизменной основной конфигурации. Оба вернули 0, файл `/Out` с токеном и
`ConfigDumpInfo.xml` совпали побайтно с файлами прямого шлюза.

## Локализованный журнал `/CheckConfig` файловой базы на Windows

Замер 13.11.2026, 1С 8.3.27.2342, временная файловая ИБ с
`tests/fixtures/designer/configuration` ([#657](https://github.com/IngvarConsulting/v8-runner-rust/issues/657),
[#678](https://github.com/IngvarConsulting/v8-runner-rust/issues/678)).
Оба режима выполнены через CLI `check` и MCP `check_syntax_designer_config`.

| Режим Конфигуратора | Язык | Код платформы | Строка `/Out` (UTF-8 с BOM) |
| --- | --- | --- | --- |
| `/CheckConfig -EmptyHandlers` | RU | 101 | `ОбщаяКоманда.ОбщаяКоманда1.МодульКоманды Пустой обработчик: "ОбработкаКоманды"` |
| `/CheckConfig -ConfigLogIntegrity` | EN | 0 | `No errors found` |

Английский журнал получен с `SystemLanguage=EN` в `bin/conf/conf.cfg` отдельной
копии выпуска. Установленный экземпляр платформы использовался для русского прогона.

## Сеансы автономного сервера через SSH-шлюз

Замер 06.10.2026. Задача: [#188](https://github.com/IngvarConsulting/v8-runner-rust/issues/188). Платформа 8.3.27.2074, macOS.

**В shell шлюза команд сеансов нет.** Режимы shell — `help`, `common`, `options`,
`config`, `infobase-tools`; у `common` только `connect-ib` и `disconnect-ib`; режимов
`session` и `infobase` нет. В текстовом режиме `help session` и `session list` печатают
общую справку, `common session list` — `Ошибка разбора параметров командной строки`.

**Встроенный клиент раннера получает отказ.** Мерили кодом раннера: копия `src/` вне
репозитория с добавленным `#[ignore]`-тестом, который открывает `AgentSession` (russh,
канал `shell` без pty, `options set --show-prompt=no --output-format=json`,
`common connect-ib`) и шлёт команды по одной. Сессия открывается за ~10 мс; ответы:

```json
> session list
[{"error-type":"CommandFormatError","message":"Ошибка разбора параметра: ","type":"error"}]
> infobase session list
[{"error-type":"CommandFormatError","message":"Ошибка разбора параметра: ","type":"error"}]
> common session list
[{"error-type":"CommandFormatError","message":"Ошибка разбора параметров командной строки","type":"error"}]
> help session
[{"error-type":"CommandFormatError","message":"Ошибка разбора параметра: session","type":"error"}]
```

В JSON-режиме `help <режим>` отвечает `CommandFormatError` для любого режима, включая
существующие (`config`, `common`); справку даёт только текстовый режим. Канал `exec`
(`ssh … "session list"`) печатает ту же общую справку и закрывается кодом 255. Запрос pty
шлюз отклоняет (`PTY allocation request failed on channel 0`).

**Сеансами шлюз управляет через отдельную подсистему SSH `scop`.** Так работает
`ibcmd session list|terminate --remote=ssh://host:port`. Подменный SSH-сервер на russh
показал запрос `ibcmd`: аутентификация `none` с именем пользователя ОС, канал `session`,
`subsystem scop`; проксирование на настоящий шлюз дало обмен:

```
C->S VER 00000001\nFIN 00000000\n
S->C VER 00000001\nFIN 00000000\n
C->S MSG 000000010000\nCMD 000000010011list-session-info\nCAP 00000001000bformat=text\nBRK 00000001\nFIN 00000001\n
S->C MSG 00000001000800000001\nCMD 000000010011list-session-info\nBRK 00000001\nARG 000000010010result=integer:0\nBRK 00000001\nOUT 0000000107acsession : faa9bf94-… \n…\nFIN 00000001\n
```

Кадр — тег, 8 hex-цифр канала, 4 hex-цифры длины, тело. `list-session-info` отвечает
текстом `ключ : значение` (52 поля на сеанс: `session`, `session-id`, `infobase`,
`app-id`, `started-at`, …); `CAP format=json` игнорируется — снова текст.
`terminate-session` несёт аргумент `data` с двоичным сериализованным телом (`VAL`,
0xb8–0xd8 байт запроса, двоичный ответ) — текстового протокола у завершения нет. Тот же
обмен воспроизвёл свой клиент на russh (`request_subsystem("scop")`, без pty): список
сеансов пришёл за ~1,5 мс. Аутентификацию `none` подсистема принимает с любым именем
(`""`, `x`, `admin`); пароль `""` — только для пустого имени (так же у shell раннера:
`authenticate_password("admin", "")` → `AuthenticationRejected`, `""` — принят). Это
отличается от замера 13.09 («шлюз — любое имя с пустым паролем»).

| Командная строка | Код | Время | Вывод |
| --- | --- | --- | --- |
| `ibcmd session list --pid=<pid>` | 0 | 1,0 с | текст `ключ : значение`, один сеанс `app-id: 1CV8C` |
| `ibcmd session list --remote=ssh://127.0.0.1:18343` без tty, ключ хоста неизвестен | 139 (SIGSEGV) | 1,0 с | `Не удалось установить подлинность узла '127.0.0.1'. … [y/n] :` |
| то же с tty (`expect`, ответ `y`) | 0 | ~1 с | ключ дописан в `~/.ssh/known_hosts`, список сеансов |
| `ibcmd session list --remote=ssh://…` без tty, ключ уже известен | 0 | 1,0 с | список сеансов |
| `ibcmd session terminate --session=<uuid> --error-message="probe 188" --remote=ssh://…` | 0 | 1,0 с | пусто; сеанс исчез из списка, процесс тонкого клиента остался жив |
| `ibcmd session terminate --session=00000000-0000-0000-0000-000000000001 --remote=ssh://…` (нет такого сеанса) | 0 | 1,0 с | пусто — отказа нет |
| то же через `--pid` | 0 | 1,0 с | пусто |
| `ibcmd session info --session=<несуществующий uuid> --remote=ssh://…` | 0 | 1,0 с | пусто |
| `ibcmd session terminate --session=not-a-uuid --remote=ssh://…` | 2 | 1,0 с | `Не указано значение параметра: session` |
| `ibcmd session list --remote=ssh://… --user= --password=` | 2 | 1,0 с | `Ошибка разбора параметра: --user=` |

```sh
B=<рабочий каталог>; T=$B/runner/target/debug/deps/v8_runner-<hash>
V8_GATE_PROBE=127.0.0.1:18343 V8_GATE_TRANSCRIPT=$B/g2.transcript \
  V8_GATE_CMDS='help config;;help session;;session list;;infobase session list;;common session list' \
  $T --ignored --exact platform::agent::tests::gate_command_probe --nocapture
expect gate.exp "help" "help common" "help infobase-tools" "session list"   # ssh -T -p 18343 -l "" 127.0.0.1
expect sshexec.exp "session list"                                          # канал exec
$P/ibcmd session list --remote=ssh://127.0.0.1:18343 </dev/null
$P/ibcmd session terminate --session=<uuid> --error-message="probe 188" --remote=ssh://127.0.0.1:18343 </dev/null
sniff $B/hostkey   # подменный сервер на 127.0.0.1:18344, проксирует subsystem в 18343
$P/ibcmd session list --remote=ssh://127.0.0.1:18344 </dev/null
scop 18343 "" none list-session-info format=json   # свой клиент russh, subsystem scop
```

**Вывод для потребителей.** Для #212: у текущего исполнителя раннера (агентский shell
через встроенный клиент) `sessions list|terminate` автономного сервера — отказ с
причиной: shell шлюза не знает команд сеансов (`CommandFormatError`). Канал к сеансам у
шлюза есть, но это другая подсистема SSH (`scop`) с собственным кадрированием; список
сеансов по ней встроенный клиент получает (замерено russh, текст `ключ : значение`), а
завершение требует двоичного тела, формат которого не описан — делать его в раннере
значит разбирать закрытый протокол. Работающий исполнитель без этого — процесс
`ibcmd session list|terminate --remote=ssh://<gate>` (или `--pid` на той же машине):
работает без терминала, если ключ хоста уже в `~/.ssh/known_hosts`; иначе без tty
`ibcmd` падает с SIGSEGV (код 139). Ответ — текст `ключ : значение` без JSON;
`terminate` несуществующего сеанса возвращает 0 с пустым выводом, поэтому успех
завершения доказывает только повторный `list`.

### Что не удалось или не мерили (#178, #188)

- Порт по умолчанию 1541 подтверждён только адресом в ошибке клиента и `ibsrv --help`:
  сервер на 1541 в замере не поднимался.
- Тонкий клиент открывает GUI; кроме факта сеанса и кода при неверном порте ничего не
  снималось, окна закрывались по таймауту.
- База без пользователей; поведение `scop` и `ibcmd --remote` с пользователями ИБ не мерили.

## Переименование расширения

Замер 06.10.2026. Задача: [#185](https://github.com/IngvarConsulting/v8-runner-rust/issues/185). Платформа 8.3.27.2074, macOS.

Стенд — файловая база с основной конфигурацией из `tests/fixtures/designer/configuration`
и расширением `Расширение1` из `tests/fixtures/designer/extension`. В копию расширения
добавлена собственная константа `Расш1_Константа1` (строка), в копию основной конфигурации —
модуль управляемого приложения и серверный модуль: по `/C` они пишут или читают константу и
выводят в файл список `РасширенияКонфигурации.Получить()` (имя и уникальный идентификатор).
Константа записана через `1cv8 ENTERPRISE /C` (толстый клиент), значение
`ДанныеРасширения1`. Перед каждым сценарием база восстанавливалась из одного снимка.
Переименованная копия расширения отличается от установленной только `<Name>Расширение2</Name>`
в `Configuration.xml` и именем в `ConfigDumpInfo.xml`.

Данные проверялись тем же клиентом после каждого шага (`/C "read|..."`, ≈3,7 с).

| Вызов | Код | Что делает платформа | Данные `Расширение1` |
| --- | --- | --- | --- |
| Конфигуратор `/LoadConfigFromFiles <копия> -Extension Расширение1`, затем `/UpdateDBCfg -Extension Расширение1` | 0, 0 | переименовывает на месте: одно расширение `Расширение2`, тот же идентификатор `7e628dbe-…` | сохранились |
| Конфигуратор `/LoadConfigFromFiles <копия> -Extension Расширение2`, затем `/UpdateDBCfg -Extension Расширение2` | 0, **1** | загрузка заводит второе расширение `Расширение2` (новый идентификатор, `hash-sum: "AAAA…"`); обновление отказывает: «Обнаружено пересечение внутренних идентификаторов с расширением конфигурации 'Расширение1'» | сохранились; пустое `Расширение2` остаётся в базе |
| `ibcmd infobase config import --extension=Расширение1 <копия>`, затем `config apply --extension=Расширение1 --force` | 0, 0 | как у Конфигуратора: переименование на месте | сохранились |
| `ibcmd infobase config import --extension=Расширение2 <копия>`, затем `config apply --extension=Расширение2 --force` | 0, **255** | второе расширение; `apply` отказывает тем же текстом про пересечение идентификаторов | сохранились; пустое `Расширение2` остаётся |
| Агент: `config load-config-from-files --dir=ext2 --extension=Расширение1`, `config update-db-cfg --extension=Расширение1` | success, success | переименование на месте | сохранились |
| Агент: то же с `--extension=Расширение2` | success, **error** | второе расширение; `update-db-cfg` отвечает `"error-type": "UnknownError"` с тем же текстом про пересечение | сохранились |

Ни один исполнитель не предупреждает, что `Name` в файлах отличается от имени в
`-Extension`/`--extension`: загрузка отвечает пустым `/Out` и `rc=0`.

**Промежуточное состояние при переименовании на месте.** После загрузки и до
`/UpdateDBCfg` расширение адресуется только по старому имени: `ibcmd ... extension list`
показывает `name: "Расширение1"` с прежним `hash-sum`, `/DumpConfigToFiles -Extension
Расширение2` отвечает `rc=1`, «…расширение конфигурации с указанным именем не найдено:
Расширение2», а выгрузка по старому имени отдаёт `<Name>Расширение2</Name>`. После
`/UpdateDBCfg` — наоборот: старое имя даёт `rc=1` с тем же текстом, новое работает.
Агент в ответе на несуществующее имя пишет пустое имя: «…расширение конфигурации '' не
найдено», `"error-type": "ExtensionNotFound"`.

**Рецепт владельца: удалить, затем загрузить под новым именем.** Исполнители ведут себя
по-разному.

| Исполнитель | Удаление активного расширения с данными | Удаление после снятия активности | Итог рецепта |
| --- | --- | --- | --- |
| Конфигуратор `/DeleteCfg -Extension Расширение1` | `rc=0` без вопроса; `/Out`: «Объект удален: Константа.Расш1_Константа1», «Расширение конфигурации было успешно удалено из информационной базы: Расширение1» | не нужно | загрузка и обновление под `Расширение2` — `rc=0`, `rc=0`; константа есть, **значение пустое** |
| `ibcmd infobase config extension delete --name=Расширение1` | `rc=1`: «[ERROR] Расширение конфигурации 'Расширение1' активно и содержит данные. Удаление расширений с данными допускается только после снятия признака активности.», и следом строка «[INFO] Удаление расширения: 'Расширение1' успешно завершено»; расширение остаётся | после `extension update --active=no` спрашивает «Принять изменения и продолжить обновление [y/n]». Без терминала: `rc=255`, «Операция не выполнена!» (stdin закрыт) или «Invalid seek» (ответ через канал). С терминалом (`expect`) и ответом `y` — `rc=0`. Ключа подтверждения у `extension delete` нет | после удаления через терминал `import` + `apply` под `Расширение2` — `rc=0`; **значение пустое** |
| Агент `config extensions delete --extension=Расширение1` | `"error-type": "ExtensionWithDataIsActive"`, тот же текст, что у `ibcmd` | после `config extensions properties set --active=no`: `"error-type": "UnknownError"`, «Запрещено использование окон. Передан ключ DisableStartupDialogs.»; расширение остаётся, неактивным | не выполнен |

Сразу после `/DeleteCfg` константы в метаданных сеанса нет; после новой загрузки она
создаётся заново («Новый объект: Константа.Расш1_Константа1») с новым идентификатором
расширения и без прежнего значения. Неактивное расширение `РасширенияКонфигурации.Получить()`
по-прежнему перечисляет, но его константы в метаданных сеанса нет.

Попутные наблюдения:

- `/LoadConfigFromFiles <dir> -Extension X /UpdateDBCfg -Extension X` одной командной
  строкой — `rc=1`, `/Out`: «Ошибка в параметрах командной строки.». Те же команды двумя
  запусками проходят.
- Расширение, загруженное Конфигуратором, ставится с `safe-mode: yes` и
  `unsafe-action-protection: yes`.
- Дважды `ibcmd` без `--data` отказал: `rc=254`, «Ошибка блокировки каталога данных
  сервера. Рабочий каталог заблокирован процессом: <pid>». К моменту проверки процесса с
  этим pid уже не было. С собственным `--data=<каталог>` отказ не повторился.

```text
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <ext> -Extension Расширение1 /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /UpdateDBCfg -Extension Расширение1 /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <ext2> -Extension Расширение1 /Out <f>   # rc=0, переименование
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <ext2> -Extension Расширение2 /Out <f>   # rc=0, второе расширение
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /UpdateDBCfg -Extension Расширение2 /Out <f>                  # rc=1, пересечение идентификаторов
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /DeleteCfg -Extension Расширение1 /Out <f>                    # rc=0, данные удалены
ibcmd infobase config extension list   --data=<d> --db-path=<ib>
ibcmd infobase config import           --data=<d> --db-path=<ib> --extension=Расширение2 <ext2>
ibcmd infobase config apply            --data=<d> --db-path=<ib> --extension=Расширение2 --force           # rc=255 при живом Расширение1
ibcmd infobase config extension delete --data=<d> --db-path=<ib> --name=Расширение1                        # rc=1, активно и содержит данные
ibcmd infobase config extension update --data=<d> --db-path=<ib> --name=Расширение1 --active=no
1cv8 DESIGNER /F <ib> /AgentMode /AgentListenAddress 127.0.0.1 /AgentPort <p> /AgentBaseDir <dir> /AgentSSHHostKeyAuto
ssh -T -l '' -p <p> 127.0.0.1    # SSH_ASKPASS с пустым паролем, SSH_ASKPASS_REQUIRE=force
  config load-config-from-files --dir=ext2 --extension=Расширение2
  config update-db-cfg --extension=Расширение2
  config extensions delete --extension=Расширение1
1cv8 ENTERPRISE /F <ib> /DisableStartupDialogs /DisableStartupMessages /C "write|<значение>|<файл>|Расш1_Константа1"
```

Каждый вызов Конфигуратора занял 3–3,5 с, `ibcmd` — 5–6,5 с.

**Вывод для потребителей (#218).** Платформа сама не отказывает, когда `Name` в файлах
отличается от имени установленного расширения. Исход задаёт имя, переданное в
`-Extension`. Со старым именем расширение переименовывается на месте с сохранением данных.
С новым именем появляется второе расширение, а обновление базы отказывает с `rc=1`
(`ibcmd` — `rc=255`). Пустое второе расширение после этого остаётся в базе, его нужно
удалять отдельно. Значит, раннеру нужна своя проверка до запуска: сравнить `Name` из
`Configuration.xml` с именем установленного расширения. Рецепт «удалить, затем загрузить»
работает, но **данные расширения при удалении теряются безвозвратно**: Конфигуратор
удаляет их без вопроса и пишет в `/Out` «Объект удален: …». Предупреждение должно говорить
именно об этом. Другие исполнители не дают пройти рецепт без вмешательства: `ibcmd` и
агент отказываются удалять активное расширение с данными. После снятия активности `ibcmd`
просит подтверждение в терминале, а агент упирается в запрет окон.

## Имя CFE до записи в целевую базу (#665)

Windows, Конфигуратор 8.3.27.2342, новые одноразовые файловые ИБ. Пакет
`YAxUnit-25.12.cfe` из релиза 25.12, внутреннее имя `YAXUNIT`.

| Команда в одноразовой ИБ | Наблюдение |
| --- | --- |
| `/LoadCfg YAxUnit-25.12.cfe -Extension DeliberatelyOtherName` | rc=0. `/DumpDBCfgList -AllExtensions` показывает рабочую запись `DeliberatelyOtherName` до применения |
| `/DumpConfigToFiles <xml> -Extension DeliberatelyOtherName -partial -listFile <list>`, в списке строка `Configuration` | rc=0. В выгруженном `Configuration.xml` поле `Name` равно `YAXUNIT` |
| `/UpdateDBCfg -Extension DeliberatelyOtherName`, имя `YAXUNIT` свободно | rc=0. После применения в списке `YAXUNIT`; тот же переход при замене существовавшего слота `DeliberatelyOtherName` |
| `/LoadCfg … -Extension DeliberatelyOtherName`, затем `/UpdateDBCfg -Extension DeliberatelyOtherName`, `YAXUNIT` уже есть | загрузка rc=0 меняет рабочую конфигурацию, обновление rc=1 сообщает о занятом имени |

Чтение дескриптора не требует `/UpdateDBCfg`. На 8.3.27.2342 оно прошло и для
CFE с заимствованным языком в пустой ИБ, где применение отказало. На 8.3.24.1819
та же последовательность `/LoadCfg` → частичная выгрузка вернула
`Name=Расширение1` для пакета фикстуры, собранного на 8.3.24.
Форму списка с одним идентификатором `Configuration` описывает
[документация 1С](https://1c-dn.com/library/v8update_2079252606_new_functionality_and_changes/).

В раннере `upload YAxUnit-25.12.cfe --ref YAXUNIT` вернул 0, а
`extensions info --name YAXUNIT` подтвердил имя и версию 25.12. На второй базе
с пустым составом `--ref DeliberatelyOtherName` и `--ref YAxUnit` вернули 2;
списки рабочей конфигурации и конфигурации БД остались пустыми. В первой базе
`--ref DeliberatelyOtherName` также вернул 2; оба списка содержали только
`YAXUNIT`, хеш применённого расширения остался прежним.

## Текущие захваты в файловом хранилище

Windows, 1С 8.5.4.2072. Две файловые базы подключены к одному тестовому
хранилищу. В окне «Хранилище конфигурации» после обновления статусов
у захваченного объекта видны владелец и время захвата. После освобождения
поле пользователя пусто, а в колонке «Дата» остаётся время версии объекта.
По одной дате нельзя определить, занят ли объект.

| Действие | Что видно в окне и в списке захватов `repo locks` |
|---|---|
| Alpha захватил документ «Заказ», Beta захватил справочник «Товары» | Заказ — Alpha, 06:02:18. Товары — Beta, 06:02:20 |
| Beta отменил захват без новой версии | Только Заказ — Alpha, 06:02:18 |
| Alpha изменил комментарий документа и поместил его в хранилище | Захватов нет. В окне у документа указана дата версии со временем 06:06:34 |

Имена, владельцы и время до секунды совпали в окне, текстовом выводе и JSON.
Проверены локальный каталог, UNC и подключённый диск SMB на том же компьютере
через localhost. Запись в `1cv8ddb.1CD` запретили на время чтения.
Смена `--login` на отсутствующего пользователя не изменила результат.
Отбор по каждому владельцу вернул соответствующую часть списка.

## Частичная загрузка в базу под хранилищем

Замер 06.10.2026. Задача: [#186](https://github.com/IngvarConsulting/v8-runner-rust/issues/186). Платформа 8.3.27.2074, macOS.

Стенд — файловая база с основной конфигурацией из фикстуры и локальное файловое
хранилище, созданное из этой базы (`/ConfigurationRepositoryCreate` подключает базу
сразу). Пользователь хранилища `Админ` захватил `Справочник.Справочник1`. В копии
XML-файлов изменён `Comment` у `Справочник1` (захвачен) и у `Перечисление1` (не захвачен).
Перед каждым сценарием база и хранилище восстанавливались из одного снимка.

| Загрузка | Код | `/Out` |
| --- | --- | --- |
| `-partial -listFile`, незахваченный объект | 1 | «Загрузка невозможна: объект метаданных Enum.Перечисление1 не захвачен в хранилище!» |
| `-partial -listFile`, захваченный объект | 0 | пусто; изменение попадает в конфигурацию (проверено выгрузкой) |
| `-files "Enums/Перечисление1.xml"` без `-partial` | 1 | тот же текст |
| `-files "Catalogs/Справочник1.xml"` без `-partial` | 0 | пусто |
| `-files "<захваченный>,<незахваченный>" -partial` | 1 | тот же текст; **не загружается ничего**, захваченный объект тоже (проверено выгрузкой) |
| список из захваченного и двух незахваченных | 1 | называется **один** объект: `Constant.Константа1`, не первый по списку |
| незахваченный объект, файл которого не изменён | 1 | тот же отказ: проверяется захват, а не наличие изменений |
| полная `/LoadConfigFromFiles <dir>` (изменённые или исходные файлы) | 1 | «Загрузка невозможна: текущая конфигурация помещена в хранилище.» |
| `ibcmd infobase config import <dir>` | 255 | «[ERROR] Операция невозможна: информационная база подключена к хранилищу конфигурации» |
| `ibcmd infobase config import files --partial --base-dir=<dir> Enums/Перечисление1.xml` | 255 | «[ERROR] Импорт файлов конфигурации из XML завершен с ошибкой. Загрузка невозможна: объект метаданных Enum.Перечисление1 не захвачен в хранилище!» |
| то же для `Catalogs/Справочник1.xml` | 0 | «[INFO] Импорт файлов конфигурации из XML успешно завершен» |
| вторая база, подключена пользователем `Другой`, `-partial` по захваченному `Админ` объекту | 1 | «Загрузка невозможна: объект метаданных Catalog.Справочник1 не захвачен в хранилище!» |

**Проверка захвата локальная.** Без `/ConfigurationRepositoryF/N/P` каждый вызов
Конфигуратора начинает `/Out` строкой «Соединение с хранилищем конфигурации не
установлено», но отвечает так же, с тем же кодом. С параметрами хранилища этой строки нет,
остальное совпадает. Решение о захвате принимается по сведениям, которые хранит сама база.
Захват другим пользователем для этой базы выглядит как «не захвачен», без имени владельца.

**Как узнать захват до запуска — команды только для чтения не нашлось.**

| Кандидат | Результат |
| --- | --- |
| `/ConfigurationRepositoryReport <f> -ReportFormat txt` и с `-GroupByObject` | `rc=0`, только история версий и комментарии; о захватах ни слова |
| `/DumpConfigToFiles`, `ConfigDumpInfo.xml` | база под хранилищем и без него отличаются только `configVersion`; сведений о захвате нет |
| `ibcmd infobase config export info` / `export status --base=<ConfigDumpInfo.xml>` | `rc=0`, `ConfigDumpInfo` и список изменений; захвата нет |
| агент (`help config`) | команд хранилища в агенте нет (по справочнику `references/1c/designer-agent/`) |
| `/ConfigurationRepositoryLock -objects <xml>` | о чужом захвате сообщает: `rc=1`, «Объект захвачен для редактирования другим пользователем: Справочник.Справочник1 (Админ)», «Ошибка захвата объектов в хранилище». Но это не проверка: свободный объект команда захватывает («Объект захвачен для редактирования: Справочник.Справочник1», `rc=0`) |

Ближе всего к проверке сама частичная загрузка: она атомарна. При любом незахваченном
объекте не загружается ничего, ответ — `rc=1` с текстом «не захвачен в хранилище». Однако
она называет только один объект, а различить отказы можно лишь по прозе.

```text
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <repo> /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <pwd> /ConfigurationRepositoryCreate /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <repo> /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <pwd> /ConfigurationRepositoryLock -objects <lock.xml> /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <dir> -partial -listFile <list.txt> /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <dir> -files "Catalogs/Справочник1.xml,Enums/Перечисление1.xml" -partial /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <dir> /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <repo> /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <pwd> /ConfigurationRepositoryReport <f.txt> -GroupByObject -ReportFormat txt /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <repo> /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <pwd> /ConfigurationRepositoryAddUser -User Другой -Pwd <pwd2> -Rights LockObjects /Out <f>
1cv8 DESIGNER /F <ib2> /DisableStartupDialogs /ConfigurationRepositoryF <repo> /ConfigurationRepositoryN Другой /ConfigurationRepositoryP <pwd2> /ConfigurationRepositoryBindCfg -forceReplaceCfg /Out <f>
ibcmd infobase config import --data=<d> --db-path=<ib> <dir>
ibcmd infobase config import files --data=<d> --db-path=<ib> --base-dir=<dir> --partial Enums/Перечисление1.xml
ibcmd infobase config export info   --data=<d> --db-path=<ib>
ibcmd infobase config export status --data=<d> --db-path=<ib> --base=<ConfigDumpInfo.xml>
```

`lock.xml`, который принял `/ConfigurationRepositoryLock`:

```xml
<Objects xmlns="http://v8.1c.ru/8.3/config/objects" version="1.0">
	<Object fullName="Справочник.Справочник1" includeChildObjects="true"/>
</Objects>
```

Каждый вызов Конфигуратора занял 3–3,7 с, `ibcmd` — 5–6 с.

**Вывод для потребителей (#220).** В базе под хранилищем полная загрузка запрещена всегда:
`rc=1` у Конфигуратора, `rc=255` у `ibcmd`. Частичная (`-partial`/`-files`, `ibcmd import
files --partial`) проходит только для объектов, которые захватила именно эта база. Отказ
атомарный, называет один объект и не требует связи с хранилищем. Пакетной команды,
которая только читает состояние захватов, не нашлось: отчёт хранилища, выгрузка и
`export info/status` о захватах молчат. `/ConfigurationRepositoryLock` о чужом захвате
сообщает, но свободный объект при этом захватывает, что противоречит решению «раннер не
захватывает». Выполнимая проверка до запуска сводится к одному: база подключена к
хранилищу, значит полная загрузка заведомо отказывает. Признак подключения — отказ полной
загрузки или `ibcmd import` с «подключена к хранилищу конфигурации». Отдельный вызов,
который только читает этот признак, тоже не мерен. Захват отдельных объектов раннер до
запуска не знает. Его отказ приходит от самой частичной загрузки: она безопасна, потому
что атомарна, но распознаётся только по прозе.

## Текущие захваты по TCP и HTTP с отдельного клиента

Замер 23.12.2026 для [#904](https://github.com/IngvarConsulting/v8-runner-rust/issues/904).
На Windows работали сервер хранилища и Конфигуратор 8.5.1.1529, публикация
`.1ccr` через Apache 2.4.56. На отдельной VM с Ubuntu 24.04.5 x86_64 запускали
`v8-runner` из `f92c191d`. Два проброса портов SSH вели к серверу хранилища и
к Apache. Общих папок не было. На клиент не копировали базу и файлы хранилища.

В двух синтетических базах Alpha захватил документ «Заказ», Beta — справочник
«Товары». Для чтения использовали третью учётную запись Reader с правом
`ReadOnly`. На каждом этапе вызывали `repo locks` по обоим адресам без отбора,
с `--filter-owner Alpha` и с `--filter-owner Beta`. В текстовом выводе и JSON
имена, владельцы и местное время до секунды совпали с окном хранилища
Конфигуратора. UUID совпали между транспортами и форматами вывода.

| Состояние | Без отбора | Alpha | Beta | Последняя версия |
|---|---|---|---|---|
| После захвата | Заказ, Товары | Заказ, 06:23:10 | Товары, 06:23:12 | 1 |
| Beta отменил захват | Заказ | Заказ, 06:23:10 | Пусто | 1 |
| Alpha поместил изменённый документ | Пусто | Пусто | Пусто | 2 |

На каждом этапе сравнили историю версий по отчётам Конфигуратора до и после
серии чтений. История и SHA-256 файла `1cv8ddb.1CD` за время каждой серии
не изменились. После помещения в версии 2 изменён только документ «Заказ».
При повторном открытии окна у обоих объектов поле пользователя пустое.

При двух захватах удалили Reader из хранилища. С прежним паролем оба способа
чтения дали код выхода 4 без списка. В это же время Beta видел оба захвата.
После восстановления Reader с тем же паролем и правом чтения оба запроса
снова вернули два объекта. Отказ удалённому пользователю и неверный пароль
дали одинаковый `platform_failure`. По этому ответу причину отказа определить
нельзя. Отдельно проверили запрет на стороне Apache (HTTP 403) и недоступный
порт на обоих транспортах (`connection_failed`). Во всех случаях ошибки
списка не было. При успешном чтении без захватов код выхода 0 и `locks: []`.

## Хранилище: случаи сомнения и признак подключения

Замер 06.10.2026. Задача: [#186](https://github.com/IngvarConsulting/v8-runner-rust/issues/186). Платформа 8.3.27.2074 (файловое хранилище, macOS) и 8.5.4.1878 (сервер хранилища в Docker).

Продолжение раздела «Частичная загрузка в базу под хранилищем». Проверены случаи, в
которых раннер сейчас переводит частичную загрузку в полную: новый объект, удаление
объекта, правка свойств корня (`Configuration.xml`).

**Стенд А (8.3.27.2074).** Файловая база из фикстуры `tests/fixtures/designer/configuration`,
файловое хранилище `<W>/repoA`, созданное из неё (`/ConfigurationRepositoryCreate`
подключает базу сразу). Пользователь `Админ`. Перед каждым сценарием база и хранилище
восстанавливались из снимка нужного состояния захватов. Контрольная база без хранилища —
копия той же базы до создания хранилища.

**Стенд Б (8.5.4.1878).** Клиент на Mac, своя файловая база, хранилище
`tcp://127.0.0.1:1542/v8rm_repo` на сервисе `repo` стенда Docker. Конфигуратор 8.5.4
запустился, отказа по лицензии не было. Хранилище из снимка не восстанавливалось:
захваты добавлялись по нарастающей, восстанавливалась только база.

Каталоги XML (копии фикстуры):

- `cfgAdd` — новый `Catalogs/Справочник2.xml` (копия `Справочник1` с новыми UUID) и строка
  `<Catalog>Справочник2</Catalog>` в `Configuration.xml`;
- `cfgDel` — нет `Enums/Перечисление1.xml` и строки `<Enum>Перечисление1</Enum>` в `Configuration.xml`;
- `cfgRoot` — в `Configuration.xml` изменён только `Comment` корня;
- `cfgCat` — изменён только `Comment` у `Справочник1` (для базовых случаев стенда Б).

Результат загрузки проверялся выгрузкой `/DumpConfigToFiles`: есть ли
`Catalogs/Справочник2.xml`, `Enums/Перечисление1.xml`, какой `Comment` у корня.
Контроль без хранилища: те же частичные загрузки `cfgAdd` и `cfgDel` в базу без
хранилища дают `rc=0`, объект добавляется и удаляется.

Списки захвата, которые принял `/ConfigurationRepositoryLock -objects`:

```xml
<!-- корень без подчинённых: «Объект захвачен для редактирования: Конфигурация» -->
<Objects xmlns="http://v8.1c.ru/8.3/config/objects" version="1.0">
	<Configuration includeChildObjects="false"/>
</Objects>
<!-- корень с подчинёнными: захвачены корень и все 45 объектов фикстуры -->
<Objects xmlns="http://v8.1c.ru/8.3/config/objects" version="1.0">
	<Configuration includeChildObjects="true"/>
</Objects>
<!-- удаляемый объект -->
<Objects xmlns="http://v8.1c.ru/8.3/config/objects" version="1.0">
	<Object fullName="Перечисление.Перечисление1" includeChildObjects="true"/>
</Objects>
```

### Случаи сомнения, 8.3.27.2074

Все загрузки — `/LoadConfigFromFiles <dir> -files "<список>" -partial` без параметров
хранилища, поэтому каждый `/Out` начинается строкой «Соединение с хранилищем
конфигурации не установлено»; в таблице она опущена.

| Захвачено | Загрузка | Код | `/Out` после первой строки | Состояние после |
| --- | --- | --- | --- | --- |
| ничего | добавление: `Configuration.xml,Catalogs/Справочник2.xml` | 1 | «Загрузка невозможна: объект метаданных Configuration не захвачен в хранилище!» | без изменений |
| корень без подчинённых | добавление: `Configuration.xml,Catalogs/Справочник2.xml` | 0 | пусто | `Справочник2` добавлен |
| корень без подчинённых | добавление только `Catalogs/Справочник2.xml` | 1 | «Ошибка добавления объекта Catalog uuid="…" : нельзя добавлять объекты метаданных без загрузки родительского объекта.» | без изменений |
| корень без подчинённых | `ibcmd infobase config import files --partial Configuration.xml Catalogs/Справочник2.xml` | 0 | «[INFO] Импорт файлов конфигурации из XML успешно завершен» | `Справочник2` добавлен |
| ничего | то же через `ibcmd` | 255 | «[ERROR] Импорт файлов конфигурации из XML завершен с ошибкой. Загрузка невозможна: объект метаданных Configuration не захвачен в хранилище!» | — |
| корень без подчинённых | удаление: `Configuration.xml` из `cfgDel` | 1 | «Загрузка невозможна: объект метаданных Enum.Перечисление1 не может быть удален!» / «Объект не захвачен в хранилище и/или не снят с поддержки.» | `Перечисление1` на месте |
| корень без подчинённых и `Перечисление1` | удаление: `Configuration.xml` из `cfgDel` | 0 | пусто | `Перечисление1` удалено |
| только `Перечисление1` | удаление: `Configuration.xml` из `cfgDel` | 1 | «Загрузка невозможна: объект метаданных Configuration не захвачен в хранилище!» | `Перечисление1` на месте |
| только `Перечисление1` | `-files "Enums/Перечисление1.xml"` из `cfgDel` (файла нет) | 1 | «Файл не обнаружен '<W>/cfgDel/Enums/Перечисление1.xml'. 2(0x00000002): No such file or directory, …» | — |
| ничего | правка корня: `Configuration.xml` из `cfgRoot` | 1 | «Загрузка невозможна: объект метаданных Configuration не захвачен в хранилище!» | без изменений |
| корень без подчинённых | правка корня: `Configuration.xml` из `cfgRoot` | 0 | пусто | `Comment` корня изменён |
| корень с подчинёнными | добавление | 0 | пусто | `Справочник2` добавлен |
| корень с подчинёнными | удаление | 0 | пусто | `Перечисление1` удалено |
| корень с подчинёнными | правка корня | 0 | пусто | `Comment` корня изменён |
| корень с подчинёнными | полная `/LoadConfigFromFiles <dir>` | 1 | «Загрузка невозможна: текущая конфигурация помещена в хранилище.» | — |
| корень с подчинёнными | `ibcmd infobase config import <dir>` | 255 | «[ERROR] Операция невозможна: информационная база подключена к хранилищу конфигурации» | — |

Итог по случаям:

1. **Добавление.** Проходит частичной загрузкой, если захвачен корень (`Configuration`),
   с `includeChildObjects` или без него. В список нужно включить и `Configuration.xml`,
   и файл нового объекта: один файл объекта отвергается («нельзя добавлять объекты
   метаданных без загрузки родительского объекта»). Без захвата корня отказ называет
   `Configuration`.
2. **Удаление.** Проходит частичной загрузкой одного `Configuration.xml`, если захвачены
   и корень, и удаляемый объект. Захват корня без захвата объекта даёт отдельный текст:
   «не может быть удален! Объект не захвачен в хранилище и/или не снят с поддержки».
   Захват объекта без корня отказывает по `Configuration`. Отказ атомарный: объект на месте.
3. **Правка свойств корня.** Проходит частичной загрузкой `Configuration.xml` при
   захваченном корне без подчинённых; без захвата отказ по `Configuration`.
4. Полная загрузка отказывает и тогда, когда захвачено всё (`includeChildObjects="true"`).

### Признак «база подключена к хранилищу», 8.3.27.2074

Сравнивались база под хранилищем (без захватов) и та же база без хранилища.

| Вызов | Под хранилищем | Без хранилища | Меняет базу |
| --- | --- | --- | --- |
| `ibcmd infobase config import <несуществующий каталог>` | 255, «[ERROR] Операция невозможна: информационная база подключена к хранилищу конфигурации» | 255, «[ERROR] Импорт конфигурации из XML завершен с ошибкой Файл не обнаружен '<W>/nonexistent_dir'» | нет: отказ до чтения каталога |
| `/LoadConfigFromFiles <несуществующий каталог>` | 1, «Файл не обнаружен '…'», строки о хранилище нет | 1, тот же текст | нет; не различает |
| `/DumpConfigToFiles <dir>` | 0, `/Out`: «Соединение с хранилищем конфигурации не установлено» | 0, `/Out` пустой | нет |
| выгрузка `/DumpConfigToFiles`, сравнение каталогов | — | — | `diff -r` пуст: в выгрузке (вместе с `ConfigDumpInfo.xml`) следа привязки нет |
| `/ConfigurationRepositoryReport <f> -ReportFormat txt` без параметров хранилища | 1, «Соединение с хранилищем конфигурации не установлено» (дважды), файла нет | 1, «Неклассифицированная ошибка работы с хранилищем конфигурации.», файла нет | нет |
| `/ConfigurationRepositoryUpdateCfg` без параметров хранилища | 1, «Соединение … не установлено» (дважды), «Ошибка обновления конфигурации из хранилища» | 1, «Неклассифицированная ошибка работы с хранилищем конфигурации.», «Ошибка обновления конфигурации из хранилища» | нет |
| `/ConfigurationRepositoryUpdateCfg` с параметрами хранилища | 0, «Обновление конфигурации из хранилища успешно завершено» (с рамкой «Начало/завершена операции с хранилищем») | 0, тот же итог без рамки; база после этого не подключена (проба `ibcmd` выше отвечает «Файл не обнаружен») | без хранилища — да: получает конфигурацию из хранилища |
| `/DumpDBCfgList` | 1, «Ошибка в параметрах командной строки.» | 1, тот же текст | — |
| `ibcmd help config`, `ibcmd help infobase` | команд хранилища конфигурации нет (8.3.27 и 8.5.4; в 8.5.4 добавились `config update` — обновление из файла — и `checksum`, к хранилищу не относятся) | — | — |
| файл базы `1Cv8.1CD` | путь хранилища, `repoA`, `Админ` открытым текстом (UTF-8, UTF-16LE) не найдены | — | — |

Кода выхода, который отличает базу под хранилищем, не нашлось: везде коды совпадают.
Различает только текст. Ближе всего к машинной проверке
`ibcmd infobase config import <несуществующий каталог>`: в базе под хранилищем она
отвечает фиксированной строкой `[ERROR] Операция невозможна: информационная база
подключена к хранилищу конфигурации` и ничего не меняет; в базе без хранилища падает на
отсутствующем каталоге и тоже ничего не меняет. Второй признак — первая строка `/Out`
у `/DumpConfigToFiles` без параметров хранилища.

### Что видно в хранилище после случаев 1–3

`/ConfigurationRepositoryCommit` не выполнялся. После добавления, удаления и правки
корня отчёт хранилища (`/ConfigurationRepositoryReport -ReportFormat txt`) показывает
одну версию — «Создание хранилища конфигурации», как до загрузок; отчёты до и после
отличаются только временем построения. Файлы хранилища после частичной загрузки
побайтно совпадают со снимком (`diff -rq` пуст); `1cv8ddb.1CD` меняется только от
самого подключения с отчётом. Частичная загрузка к хранилищу не обращается и в него
ничего не помещает: изменения остаются в конфигурации базы.

### Сервер хранилища, 8.5.4.1878

| Захвачено | Загрузка | Код | `/Out` после «Соединение … не установлено» |
| --- | --- | --- | --- |
| ничего | `-files "Catalogs/Справочник1.xml" -partial` (изменён) | 1 | «Загрузка невозможна: объект метаданных Catalog.Справочник1 не захвачен в хранилище!» |
| ничего | полная `/LoadConfigFromFiles <dir>` | 1 | «Загрузка невозможна: текущая конфигурация помещена в хранилище.» |
| ничего | добавление, удаление, правка корня (как выше) | 1 | каждое: «… объект метаданных Configuration не захвачен в хранилище!» |
| ничего | `ibcmd infobase config import <dir>` | 255 | «[ERROR] Операция невозможна: информационная база подключена к хранилищу конфигурации» |
| `Справочник1` | `-files "Catalogs/Справочник1.xml" -partial` | 0 | пусто |
| корень без подчинённых | добавление `Configuration.xml,Catalogs/Справочник2.xml` | 0 | пусто; `Справочник2` добавлен |
| корень без подчинённых | удаление (`Configuration.xml` из `cfgDel`) | 1 | «… Enum.Перечисление1 не может быть удален!» / «Объект не захвачен в хранилище и/или не снят с поддержки.» |
| корень и `Перечисление1` | удаление | 0 | пусто; `Перечисление1` удалено |
| корень и `Перечисление1` | правка корня | 0 | пусто; `Comment` изменён |
| корень и `Перечисление1` | `ibcmd … import files --partial Configuration.xml Catalogs/Справочник2.xml` | 0 | «[INFO] Импорт файлов конфигурации из XML успешно завершен» |
| корень с подчинёнными | полная `/LoadConfigFromFiles <dir>` | 1 | «Загрузка невозможна: текущая конфигурация помещена в хранилище.» |

Признак подключения на 8.5.4:

| Вызов | Под хранилищем | Без хранилища |
| --- | --- | --- |
| `ibcmd infobase config import <несуществующий каталог>` | 255, «[ERROR] Операция невозможна: информационная база подключена к хранилищу конфигурации» | 255, «[ERROR] Импорт конфигурации из XML завершен с ошибкой Файл не обнаружен '…'» |
| `/DumpConfigToFiles <dir>` | 0, «Соединение с хранилищем конфигурации не установлено» | 0, `/Out` пустой; выгрузки совпадают (`diff -r` пуст) |
| `/ConfigurationRepositoryReport <f>` без параметров хранилища | 1, «Соединение … не установлено» (дважды) | **не завершился**: процесс висел 3 мин 27 с без вывода, снят `kill` (`rc=143`, `/Out` пустой). Окна не смотрели; вероятно, модальный диалог |

Отчёт хранилища после всех загрузок — одна версия. **Поведение то же**, что у файлового
хранилища 8.3.27; отличие только в зависании отчёта без параметров на базе без
хранилища.

Время: Конфигуратор 8.3.27 — 2,6–3,8 с на вызов, `ibcmd` 8.3.27 — 5–6 с; Конфигуратор
8.5.4 — 11,2–11,6 с, `ibcmd` 8.5.4 — 22–23 с, создание серверного хранилища — 12,7 с.

Стенд Б после замера: каталог `/var/lib/onec/repo/v8rm_repo` в контейнере `repo` удалён,
`/var/lib/onec/repo` снова пуст. Хранилища `test` в этом каталоге не было ни до, ни после
замера: до создания `v8rm_repo` каталог был пуст, файлов `1cv8ddb.1CD` в контейнере не было.
Контейнеры, compose и база `dev` не трогались.

Сбой подготовки: первые попытки `/ConfigurationRepositoryCreate` возвращали `rc=1`
«Создание хранилища конфигурации завершилось с ошибкой», потому что zsh не разбивает
переменную на слова и параметры хранилища ушли одним аргументом. С отдельными
аргументами создание прошло; к поведению платформы это не относится.

```text
# 8.3.27.2074, стенд А
ibcmd infobase create --data=<d> --db-path=<ib>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <cfg> /UpdateDBCfg /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <W>/repoA /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <пароль> /ConfigurationRepositoryCreate /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <W>/repoA /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <пароль> /ConfigurationRepositoryLock -objects <lock_cfg_obj.xml> /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <W>/cfgAdd -files "Configuration.xml,Catalogs/Справочник2.xml" -partial /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <W>/cfgAdd -files "Catalogs/Справочник2.xml" -partial /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <W>/cfgDel -files "Configuration.xml" -partial /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <W>/cfgDel -files "Enums/Перечисление1.xml" -partial /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <W>/cfgRoot -files "Configuration.xml" -partial /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <W>/cfgRoot /Out <f>
ibcmd infobase config import files --data=<d> --db-path=<ib> --base-dir=<W>/cfgAdd --partial Configuration.xml Catalogs/Справочник2.xml
ibcmd infobase config import --data=<d> --db-path=<ib> <W>/cfgRoot
ibcmd infobase config import --data=<d> --db-path=<ib> <W>/nonexistent_dir
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /DumpConfigToFiles <dir> /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /LoadConfigFromFiles <W>/nonexistent_dir /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryReport <f.txt> -ReportFormat txt /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryUpdateCfg /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <W>/repoA /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <пароль> /ConfigurationRepositoryUpdateCfg /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /DumpDBCfgList /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF <W>/repoA /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <пароль> /ConfigurationRepositoryReport <f.txt> -ReportFormat txt /Out <f>

# 8.5.4.1878, стенд Б: те же формы, хранилище на сервере
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF tcp://127.0.0.1:1542/v8rm_repo /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <пароль> /ConfigurationRepositoryCreate /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /ConfigurationRepositoryF tcp://127.0.0.1:1542/v8rm_repo /ConfigurationRepositoryN Админ /ConfigurationRepositoryP <пароль> /ConfigurationRepositoryLock -objects <lock.xml> /Out <f>
docker compose exec -T repo sh -c 'rm -rf /var/lib/onec/repo/v8rm_repo; ls -la /var/lib/onec/repo'
```

**Вывод для потребителей (#220).** До запуска раннер может узнать только одно: база
подключена к хранилищу. Надёжного кода выхода для этого нет. Без изменений базы признак
даёт `ibcmd infobase config import <несуществующий каталог>`: фиксированная строка
«[ERROR] Операция невозможна: информационная база подключена к хранилищу
конфигурации» против «Файл не обнаружен» у базы без хранилища, код 255 в обоих случаях.
Второй признак — первая строка `/Out` у `/DumpConfigToFiles`. Оба различаются только по
тексту. Захваты по-прежнему не читаются. Под хранилищем полная загрузка отказывает
всегда, даже при захвате всей конфигурации, поэтому переводить случай сомнения в полную
загрузку бесполезно. Все три случая выполнимы частичной загрузкой, если захвачено нужное:
новый объект — `Configuration.xml` вместе с файлом объекта при захваченном корне;
удаление — `Configuration.xml` без удалённого объекта при захваченных корне и самом
удаляемом объекте; правка корня — `Configuration.xml` при захваченном корне. Иначе
частичная загрузка отказывает атомарно (`rc=1` у Конфигуратора, `rc=255` у `ibcmd`) и
называет объект: `Configuration` при незахваченном корне или «не может быть удален» при
незахваченном удаляемом объекте. В хранилище при этом ничего не попадает. Серверное
хранилище 8.5.4.1878 ведёт себя так же, как файловое 8.3.27.2074.

## Частичная загрузка структурных изменений

Замер 06.11.2026 для [#379](https://github.com/IngvarConsulting/v8-runner-rust/issues/379).
Windows, 8.3.27.2074, отдельная файловая копия DemoTrd без хранилища. В рабочую
конфигурацию копии загружен минимальный набор из `tests/fixtures/designer/configuration`.
Добавляемый справочник содержит управляемую форму и модуль объекта. После каждой
загрузки конфигурация повторно выгружалась в отдельный каталог. Изменения к конфигурации
базы данных не применялись.

```text
1cv8 DESIGNER /F <copy> /N <user> /DisableStartupDialogs /DisableStartupMessages /LoadConfigFromFiles <src> -partial -listFile <list> /Out <log>
1cv8 DESIGNER /F <copy> /N <user> /DisableStartupDialogs /DisableStartupMessages /DumpConfigToFiles <after> /Out <log>
ibcmd infobase config import files --partial --base-dir=<src> --db-path=<copy> --data=<data> --user=<user> <files…>
# SSH shell агента, после common connect-ib
config load-config-from-files --dir=<staged> --partial --list-file=<list>
config dump-config-to-files --dir=<after>
```

Список Конфигуратора и агента в UTF-8 с BOM, пути относительно источников, строки
разделены CRLF. В каталоге обмена агента для добавления лежали только перечисленные
файлы, для удаления только `Configuration.xml`.

| Случай | Список | Результат после выгрузки |
| --- | --- | --- |
| Правка комментария корня | `Configuration.xml` | Конфигуратор, rc=0, комментарий изменился |
| Новый справочник с подкаталогами | Корень, XML справочника, `Forms/…xml`, `Forms/…/Ext/Form.xml`, `Ext/ObjectModule.bsl` | Конфигуратор и `ibcmd`, rc=0, агент `success`. Справочник, форма и модуль выгружены |
| Удаление целого справочника | Только `Configuration.xml`, из которого удалено объявление | Конфигуратор и `ibcmd`, rc=0, агент `success`. Справочник исчез |
| XML справочника удалён, объявление оставлено | Только `Configuration.xml` | Конфигуратор, rc=0, справочник остался |
| Удалён `Ext/ObjectModule.bsl` оставшегося справочника | Корень и XML справочника | Конфигуратор, rc=0, модуль остался |
| Удалены `Ext/Help.xml` и `Ext/Help/ru.html` оставшегося справочника | Корень и XML справочника | Конфигуратор, rc=0, справка осталась |
| Удалено `Templates/…/Ext/Template.xml` | Корень, XML справочника и XML макета | Конфигуратор, rc=0, содержимое макета осталось |
| Правка корня расширения формата Конфигуратора | Только `Configuration.xml` расширения. К командам добавлено `-Extension <имя>` у Конфигуратора или `--extension=<имя>` у `ibcmd` и агента | Конфигуратор и `ibcmd`, rc=0, агент `success`. В выгрузке расширения видна правка комментария |
| Новый и удалённый параметр сеанса в расширении | Для добавления корень и XML параметра, для удаления только корень | Конфигуратор и `ibcmd`, rc=0, агент `success`. Повторная выгрузка подтвердила добавление и удаление |
| Восстановление объявления справочника без правки файлов объекта | Только `Configuration.xml`; XML справочника и модуль доступны в каталоге исходников, для агента в каталоге обмена | Конфигуратор и `ibcmd`, rc=0, агент `success`. Повторная выгрузка показала справочник с модулем. Предшествующая загрузка корня без объявления удалила справочник, хотя файлы оставались в источниках |
| Длинный файл списка | Корень и 25 новых перечислений | Конфигуратор, один вызов с 26 файлами, rc=0, все 25 перечислений выгружены |

`ibcmd help config` в 8.3.27.2074 и 8.5.4.1683 описывает у `import files`
позиционные `<File1 ... FileN>` и `--archive` для архива XML. Параметра для файла
со списком аргументов в справке нет. Прямой запуск `ibcmd infobase config import files
--partial --help` с 1000 позиционными путями длиной 53 символа каждый отказал в обеих
сборках с Win32 206 до запуска процесса. Прогоны загрузки на 8.5 не проводились.


### 8.3.24 и 8.5.4: прогон раннера и удаление модуля

Замер 06.11.2026 при приёмке [#523](https://github.com/IngvarConsulting/v8-runner-rust/pull/523). Windows,
файловая база, новая на каждую пару «платформа и исполнитель», раннер из ветки PR. После каждого
`push` конфигурацию выгружали заново. Наборы — выгрузка пустой базы этой же платформы
(формат 2.17 у 8.3.24, 2.22 у 8.5.4) и справочник с подменённым номером формата.

| Сценарий | Ответ `push` | 8.3.24.1819, Конфигуратор и `ibcmd` | 8.5.4.2028, Конфигуратор и `ibcmd` |
| --- | --- | --- | --- |
| Новый объект с модулем | частичная, 3 файла | есть в выгрузке | есть в выгрузке |
| Правка корня | частичная, 1 файл | есть | есть |
| Правка модуля | частичная, 2 файла | есть | есть |
| Удалён только модуль | полная | модуля нет | **модуль остался** |
| Удалён целый объект | частичная, 1 файл | объекта нет | объекта нет |
| 26 новых объектов | частичная, 27 файлов | есть | есть |

**Полная загрузка на 8.5.4 не удаляет модуль.** Отдельный опыт без раннера:
`1cv8 DESIGNER /F <база> /LoadConfigFromFiles <каталог>` после удаления `Catalogs/<имя>/Ext/ObjectModule.bsl`,
затем `/UpdateDBCfg` и `/DumpConfigToFiles`. Все вызовы вернули 0. На 8.5.4.1878 и 8.5.4.2028 модуль остался в выгрузке
с прежним текстом. На 8.3.24.1819, 8.3.27.2342 и 8.5.1.1529 его нет. У `ibcmd` на 8.5.4.2028 итог такой
же: `push` ответил успехом, модуль остался. Справку и содержимое макета этот опыт не проверял.

**Автономный сервер.** На 8.3.27.2342 раннер через прямой шлюз добавил и удалил объект частичной загрузкой, через SSH-шлюз
с `exchange: sftp` добавил объект; повторная выгрузка это подтвердила. На 8.3.24.1819 загрузка через прямой шлюз прошла,
а клиент `/UpdateDBCfg` не завершался. Отдельный опыт без раннера, новая база на каждый запуск, правка корня, `/LoadConfigFromFiles`, затем
`/UpdateDBCfg` через прямой шлюз: на 8.3.24.1819 из шести запусков два не завершились за 70 с, остальные заняли 4 с;
на 8.3.27.2342 из шести запусков зависаний нет. Зависание случайное и от `-NoTruncate` не зависит. В одном таком случае
поколение после снятия клиента уже изменилось: применение прошло, а клиент не вышел. На 8.3.25 и 8.3.26 было по одному
запуску без зависания, этого мало для вывода.

## Кластер в Docker: стенд

Разделы о `rac`, `CREATEINFOBASE` и поколении у базы СУБД сняты 06.10.2026 на другой сборке —
**8.5.4.1878**: кластер (`ragent`, `ras`) и PostgreSQL 17.10 из сборки Postgres Pro для 1С в Docker (`linux/amd64` под эмуляцией
на macOS), `rac` и `ibcmd` внутри контейнеров, `1cv8` на Mac той же сборки. Сервера 8.3.27 под
рукой не было; на 8.3.27 эти факты не перепроверены. В клиентской поставке 8.5.4.1878 для macOS
утилиты `rac` нет. Базы без пользователей ИБ. Пароли в командных строках заменены на `<пароль>`.
Выводы этих разделов о составе ключей и учётных данных относятся к 8.5.4 и не переносятся на 8.3.27
без перепроверки.

## rac: команды, ключи и учётные данные

Замер 06.10.2026. Задача: [#180](https://github.com/IngvarConsulting/v8-runner-rust/issues/180). Платформа 8.5.4.1878 (кластер в Docker linux/amd64 под эмуляцией на macOS, PostgreSQL 17.10).

**Справка.** `rac help` (rc=0) перечисляет режимы `agent, cluster, manager, server, process, service, infobase,
connection, session, lock, rule, profile, counter, limit, service-setting-server, binary-data-storage,
service-setting-cluster`. Общий аргумент — `<host>[:<port>]`, по умолчанию `localhost:1545`.

- `session`: общие `--cluster=<uuid>` (обязательный), `--cluster-user`, `--cluster-pwd`, `--cluster-key=<path>`;
  команды `info --session=<uuid> [--licenses]`, `list [--infobase=<uuid>] [--licenses]`,
  `terminate --session=<uuid> [--error-message=<string>]`, `interrupt-current-server-call --session=<uuid> [--error-message]`.
- `infobase`: те же общие ключи кластера; команды `info`, `summary info|list|update`, `create`, `update`, `drop`.
  **Ключей `--infobase-user`/`--infobase-pwd` в 8.5.4 нет ни у одной команды.** `info`, `update`, `drop`
  принимают `--infobase=<uuid>` **или** `--name=<name>`.
- `infobase create`: обязательные по справке `--name`, `--dbms=MSSQLServer|PostgreSQL|IBMDB2|OracleDatabase`,
  `--db-server`, `--db-name`, `--locale`; необязательные `--create-database`, `--db-schema`, `--db-user`, `--db-pwd`,
  `--descr`, `--date-offset`, `--security-level`, `--denied-from/-to/-message/-parameter`, `--permission-code`,
  `--sessions-deny=on|off`, `--scheduled-jobs-deny=on|off`, `--license-distribution=deny|allow` и прочие.
- `infobase update`: те же поля без обязательных плюс `--data-version=<version>` (оптимистичная блокировка).
- `infobase drop`: `--infobase|--name`, `--drop-database`, `--clear-database`.
- `agent`: `--agent-user`, `--agent-pwd`, `--agent-key`; `admin list|register|remove`. У `register` ключи
  `--name`, `--pwd`, `--publickey`, `--descr`, `--auth=pwd[,os,publickey]`, `--os-user`, `--read-only=yes|no`,
  `--password-auth-from-localhost-only=yes|no`, `--data-version`. У `cluster admin` — тот же набор.
- `cluster list` ключа `--agent-user` не принимает: `Ошибка разбора параметра: --agent-user=…`, rc=255.

**Ответы `infobase create`** (списки администраторов пусты):

| Вызов | rc | Ответ |
| --- | --- | --- |
| полный, `--create-database`, БД нет | 0 | `infobase : <uuid>` и `data-version : <64 hex>`; БД создана, 82 таблицы; ~7 с |
| то же имя повторно | 255 | `Информационная база v8rm_r1 уже зарегистрирована в кластере серверов 1С:Предприятия` |
| без `--locale` / `--dbms` / `--cluster` | 255 | `Ошибка разбора параметра: locale` (`dbms`, `cluster`) |
| без `--db-user`/`--db-pwd` | 255 | `Ошибка операции администрирования` / `Сервер баз данных не обнаружен` / `…fe_sendauth: no password supplied` |
| без `--create-database`, БД нет | 255 | `…Сервер баз данных не обнаружен` / `…база данных "v8rm_r3" не существует` |
| `--create-database`, пустая БД уже есть | 0 | создана, 82 таблицы в существующей БД |
| без `--create-database`, пустая БД есть | 0 | создана, 82 таблицы — структура пишется и без ключа |
| `--create-database`, БД уже держит другую ИБ, новое имя | 0 | **молча** зарегистрирована вторая ИБ на той же БД; конфигурация в БД сохранилась (поколение `ibcmd` до и после одно и то же) |

У созданной через `rac` базы по умолчанию `license-distribution: deny`, `scheduled-jobs-deny: off`.

**Запрет сеансов.** `infobase update --sessions-deny=on --denied-message=… --permission-code=… --scheduled-jobs-deny=on`
— rc=0, пустой вывод; `infobase info` показывает `sessions-deny : on`, `denied-message : "Обновление v8rm"`,
`permission-code : "v8rmcode"`, `scheduled-jobs-deny : on`. Снятие — `--sessions-deny=off --denied-message= --permission-code= --scheduled-jobs-deny=off`,
пустые значения поля очищают. Ошибки: без `--infobase`/`--name` — `Ошибка разбора параметра: infobase`;
неизвестное имя — `Информационная база с указанным идентификатором не найдена`; устаревший `--data-version` —
`Данные были изменены или удалены другим пользователем. Необходимо перечитать данные и начать редактировать заново.`;
все rc=255.

**Сеансы.** `session list --infobase=<uuid>` после `rac`-операций показывает сеанс самого RAS (`app-id : RAS`,
`user-name :` пусто). `session terminate --session=<uuid> --error-message=…` — rc=0, сеанс исчез. Несуществующий
UUID — `Сеанс с указанным идентификатором не найден`, rc=255; без `--session` — `Ошибка разбора параметра: session`.

**Администраторы.** Все отказы — rc=255.

| Состояние | Операция | Без учётных данных | С учётными данными |
| --- | --- | --- | --- |
| оба списка пусты | любая (`infobase create/info/update/drop`, `session list/terminate`, `cluster admin list`, `agent admin list`) | rc=0 | — |
| есть администратор кластера | `infobase summary list/info/update/create`, `session list/terminate`, `cluster admin list/register` | `Администратор кластера не аутентифицирован` | `--cluster-user/--cluster-pwd` → rc=0; неверный пароль — тот же текст |
| есть администратор кластера | `cluster list`, `cluster info` | rc=0 | — |
| есть администратор центрального сервера | `agent admin list/register` | `Администратор центрального сервера не аутентифицирован` | `--agent-user/--agent-pwd` → см. ниже |
| есть администратор центрального сервера | `cluster list`, `infobase …` с ключами кластера | без изменений (агентский пароль не нужен) | — |

`register` по умолчанию ставит `password-auth-from-localhost-only : yes`, и это ограничение действует:

| Где `rac` → куда | админ кластера (`yes`) | админ центрального сервера (`yes`) | оба с `=no` |
| --- | --- | --- | --- |
| `ras` → `localhost:1545` | rc=0 | rc=255 `Ошибка операции администрирования` / `Аутентификация по паролю доступна только с локальной машины` | rc=0 |
| `ras` → `ras:1545` | rc=0 | rc=255, тот же текст | rc=0 |
| `srv` → `ras:1545` | rc=255 `Аутентификация по паролю доступна только с локальной машины` | rc=255, тот же текст | rc=0 |
| `srv` → временный `ras` в `srv` на `localhost:1546` | rc=0 | rc=0 | rc=0 |

То есть «локально» для администратора кластера — `rac` на одной машине с RAS, для администратора центрального
сервера — RAS на одной машине с `ragent`. Администратор с `=yes`, зарегистрированный через удалённый RAS, этим же
RAS уже не удаляется — пришлось поднимать временный `ras` внутри `srv` (запасной выход, процесс потом остановлен).

**IPv6.** `ras` слушает только IPv4 (`0.0.0.0:1545`, в `/proc/net/tcp6` слушателей нет), поэтому проверялся разбор
адреса: внутри `ras` поднят `nc -6 -l ::1 1546` (контроль `nc -6 ::1 1546` доходит, 3 байта).

| Адрес | Ответ `rac cluster list` | Байт у слушателя `::1` |
| --- | --- | --- |
| `[::1]:1546`, `[::1]:1545`, `[::1]`, `[0:0:0:0:0:0:0:1]:1545` | `Ошибка соединения с сервером` / `[:0` (`[0:0`) / `Already open`, rc=255 | 0 |
| `::1:1546`, `::1` | `Ошибка соединения с сервером` / `Connection refused`, rc=255 | 0 |
| `ip6-localhost:1546` (в `/etc/hosts` = `::1`) | `…ip6-localhost:1546` / `Host not found (authoritative)`, rc=255 | 0 |
| контроль: `127.0.0.1:1547` с `nc -4 -l` | соединение есть (32 байта получено) | — |

Скобки `rac` 8.5.4.1878 не разбирает: адрес режется по первому `:`, хостом становится `[`, портом 0. С Mac
`rac` проверить нельзя — его нет в клиентской поставке на macOS; кроме того, Docker публикует 1545 только на
`127.0.0.1` (`nc -6 -z ::1 1545` с Mac — rc=1).

```sh
# rac — в контейнере: docker compose exec -T ras rac …
rac help ; rac help session ; rac help infobase ; rac help agent ; rac help cluster
rac cluster list localhost:1545
rac infobase create --cluster=<cl> --create-database --name=v8rm_r1 --dbms=PostgreSQL --db-server=db \
  --db-name=v8rm_r1 --db-user=postgres --db-pwd=<пароль> --locale=ru localhost:1545
rac infobase update --cluster=<cl> --infobase=<ib> --sessions-deny=on --denied-message="Обновление v8rm" \
  --permission-code=v8rmcode --scheduled-jobs-deny=on localhost:1545
rac infobase update --cluster=<cl> --name=v8rm_r1 --sessions-deny=off --denied-message= --permission-code= \
  --scheduled-jobs-deny=off localhost:1545
rac infobase info --cluster=<cl> --name=v8rm_r1 localhost:1545
rac session list --cluster=<cl> --infobase=<ib> localhost:1545
rac session terminate --cluster=<cl> --session=<uuid> --error-message="v8rm terminate" localhost:1545
rac cluster admin register --cluster=<cl> --name=v8rm_cadm --pwd=<пароль> --auth=pwd localhost:1545
rac infobase summary list --cluster=<cl> --cluster-user=v8rm_cadm --cluster-pwd=<пароль> localhost:1545
rac agent admin register --name=v8rm_aadm --pwd=<пароль> --auth=pwd localhost:1545
rac agent admin list --agent-user=v8rm_aadm --agent-pwd=<пароль> localhost:1545
# временный RAS внутри srv для локальной аутентификации:
docker compose exec -d -u onec srv /opt/1cv8/x86_64/8.5.4.1878/ras cluster --port=1546 localhost:1540
rac infobase drop --cluster=<cl> --name=v8rm_r1 --drop-database localhost:1545
rac cluster list '[::1]:1545'
```

**Вывод для потребителей.** Учётные данные (#212): `cluster list`/`cluster info` не требуют ничего; всё про базы и
сеансы (`infobase create|info|update|drop`, `session list|terminate`) требует администратора кластера, если его
список не пуст, и только его — пароль центрального сервера этим операциям не нужен и `rac` их даже не примет
(`cluster list --agent-user` — ошибка разбора). Администратор центрального сервера нужен только для `agent …`.
Учётных данных пользователя ИБ `rac` 8.5.4 не принимает вовсе. Отказ аутентификации различим только по тексту
(`…не аутентифицирован`, `Аутентификация по паролю доступна только с локальной машины`), код всегда 255; учитывать
`password-auth-from-localhost-only=yes` по умолчанию: рабочая учётная запись для удалённого RAS должна быть
зарегистрирована с `=no`. Запасной путь создания (#204): `rac infobase create … --create-database --locale=…`
печатает `infobase : <uuid>` — это и есть признак «создана»; «уже была» — rc=255 с текстом «уже зарегистрирована»;
`--create-database` не защищает от регистрации второй ИБ на чужой непустой БД. Удаление с `--drop-database` сносит
БД, даже если на неё зарегистрирована ещё одна ИБ. Адрес RAS для `rac` — только IPv4 или имя, разрешаемое в IPv4.

### Дополнительный замер на 8.3.27.2074 (Windows)

Замер 06.11.2026 для [#180](https://github.com/IngvarConsulting/v8-runner-rust/issues/180).
Отдельный кластер с собственным каталогом реестра, `ragent` на порту 45800,
менеджер на 45801, рабочие порты 45820–45829, RAS на 45805 и его монитор на 45806.
Для замера выделили отдельные регистрации ИБ, базы и логины в локальном SQL Server.
DemoTrd восстановлена из `/DumpIB` файловой копии `1Cv8.1CD`. Регламентные задания
запрещены при регистрации. Выгрузка и восстановление завершились успешно.
У файловой и серверной копий совпал непустой результат `/GetConfigGenerationID`
при входе как `Администратор` с пустым паролем.

**Справка** (`rac help session`, `rac help infobase`, `rac help cluster`,
`rac help agent` — код 0).

- `session list [--infobase=<uuid>] [--licenses]` и
  `session terminate --session=<uuid> [--error-message=<string>]` используют
  общие `--cluster=<uuid>`, `--cluster-user`, `--cluster-pwd`.
- `infobase info|update|drop` принимает `--infobase=<uuid>` или `--name=<name>`
  и `--infobase-user` / `--infobase-pwd`. В справке `session` и
  `infobase create` ключей пользователя ИБ нет.
- `infobase update` принимает `--sessions-deny=on|off`, `--denied-from`,
  `--denied-to`, `--denied-message`, `--denied-parameter`, `--permission-code`
  и отдельно `--scheduled-jobs-deny=on|off`. В справке `update` нет
  `--data-version`.
- Для `infobase create` справка требует `--cluster`, `--name`,
  `--dbms=MSSQLServer|PostgreSQL|IBMDB2|OracleDatabase`, `--db-server`,
  `--db-name`, `--locale`. Дополнительные ключи из справки
  `--create-database`, `--db-user`, `--db-pwd`, `--descr`, `--date-offset`,
  `--security-level`, `--scheduled-jobs-deny`, `--license-distribution`.
  `--sessions-deny` указан у `update`.

**Администраторы.** Сеансы проверены на восстановленной DemoTrd, создание —
на отдельных пустых БД. «Кластер» означает `--cluster-user/--cluster-pwd`,
«центральный сервер» — `--agent-user/--agent-pwd`.
«0 без реквизитов» означает, что у вызова есть идентификаторы, указанные ниже,
и отсутствуют ключи аутентификации администратора 1С.

| Списки администраторов | `session list`, `session terminate`, `infobase create` | `agent admin list` |
| --- | --- | --- |
| Оба пусты | 0 без реквизитов | 0 без реквизитов |
| Только центральный сервер | 0 без реквизитов | 0 с реквизитами центрального сервера |
| Только кластер | 0 с реквизитами кластера | 0 без реквизитов |
| Оба заполнены | 0 с реквизитами кластера | 0 с реквизитами центрального сервера |

В заполненном списке отсутствие реквизитов и неверный пароль дали одинаковый
код Windows `4294967295` (`0xFFFFFFFF`, знаковое `-1`). Для трёх операций
кластера вывод был «Администратор кластера не аутентифицирован».
У `agent admin list` пропуск реквизитов дал «Администратор центрального сервера
не аутентифицирован», а неверный пароль — «Администратор кластера не аутентифицирован».
Уровень учётных данных следует определять по операции.
`cluster list` вернул 0 без реквизитов во всех четырёх состояниях. В каждом
состоянии завершили сеанс Конфигуратора пользователя `Администратор` и проверили,
что его UUID исчез из повторного `session list`. `infobase create` вывел
`infobase : <uuid>`, регистрация подтвердилась по этому UUID. Для каждой
регистрации использовали отдельную заранее созданную пустую БД SQL Server.

**Запрет и разрешение начала сеансов.** На той же сборке с восстановленной
DemoTrd это проверено в [#521](https://github.com/IngvarConsulting/v8-runner-rust/pull/521),
см. [замер блокировки](#блокировка-начала-сеансов-в-кластере-и-на-автономном-сервере).
При заполненном списке администраторов кластера и пользователях ИБ
`infobase update` требует оба уровня. Без реквизитов кластера или с неверным
паролем кластера — `0xFFFFFFFF`, «Администратор кластера не аутентифицирован».
С верными реквизитами кластера и без реквизитов ИБ либо с неверными реквизитами ИБ —
`0xFFFFFFFF`, «Недостаточно прав пользователя на информационную базу …».
Успешные запрет и разрешение вернули 0, изменение флага подтверждено через
`infobase info`. Ключи центрального сервера этой команде не передаются.

```text
ragent.exe /agent /port 45800 /regport 45801 /range 45820:45829 /d <registry>
ras.exe cluster --port=45805 --monitor-port=45806 127.0.0.1:45800
rac cluster list <ras>
rac cluster admin register --cluster=<cl> --name=i180cluster --pwd=<cluster-pwd> --auth=pwd <ras>
rac agent admin register --name=i180agent --pwd=<agent-pwd> --auth=pwd <ras>
rac agent admin list <agent-auth> <ras>
rac agent admin remove --name=i180agent <agent-auth> <ras>
rac session list --cluster=<cl> --infobase=<ib> <cluster-auth> <ras>
rac session terminate --cluster=<cl> --session=<session> --error-message="i180 terminate" <cluster-auth> <ras>
rac infobase create --cluster=<cl> --create-database --name=<db> --dbms=MSSQLServer --db-server=localhost --db-name=<db> --db-user=<db> --db-pwd=<db-pwd> --locale=ru --scheduled-jobs-deny=on <cluster-auth> <ras>
rac infobase summary info --cluster=<cl> --infobase=<new-ib> <cluster-auth> <ras>
rac infobase update --cluster=<cl> --infobase=<ib> <cluster-auth> <ib-auth> --sessions-deny=on --scheduled-jobs-deny=on "--denied-message=I469 maintenance" --permission-code=i469pass <ras>
rac infobase update --cluster=<cl> --infobase=<ib> <cluster-auth> <ib-auth> --sessions-deny=off --scheduled-jobs-deny=on --denied-message= --permission-code= <ras>
rac infobase info --cluster=<cl> --infobase=<ib> <cluster-auth> <ib-auth> <ras>
```

`<ras>` — `127.0.0.1:45805`, `<cl>` и `<ib>` — UUID кластера и ИБ,
`<session>` — UUID из `session list`, `<new-ib>` — UUID из `infobase create`.
`<cluster-auth>` и `<agent-auth>`
обозначают соответствующие пары ключей администратора. `<ib-auth>` —
`--infobase-user=Администратор --infobase-pwd=` для этой копии DemoTrd.

Матрицу начали с пустых списков, затем зарегистрировали центрального
администратора, удалили его, зарегистрировали администратора кластера
и повторно зарегистрировали центрального администратора. В 8.3.27.2074
`agent admin register` с `--password-auth-from-localhost-only=no` вернул
`0xFFFFFFFF` и «Ошибка разбора параметра: --password-auth-from-localhost-only=no».
Регистрация с `--auth=pwd` без этого ключа прошла с кодом 0.

**IPv6.** `rac cluster list '[::1]:45807'` вернул `0xFFFFFFFF` и
«Ошибка соединения с сервером» / `[:0` / «Этот хост неизвестен».
Тестовый слушатель `[::1]:45807` получил пять байт от контрольного клиента
и ни одного соединения от `rac`. Контрольный слушатель IPv4 на
`127.0.0.1:45808` получил восемь байт от `rac`, а запрос к настоящему RAS
по `127.0.0.1:45805` вернул 0. Скобочный адрес эта сборка `rac` не разбирает.

**Для #212 и #204.** Для чтения и завершения сеансов нужен администратор
кластера при заполненном списке. Для изменения допуска к сеансам на базе
с пользователями нужны также реквизиты ИБ. Центральный администратор
не нужен для этих вызовов и для создания базы. Запасной вызов
`infobase create --create-database` подтверждает успешную регистрацию
строкой `infobase : <uuid>`. Создание физической БД с нуля проверено
на PostgreSQL в замере 8.5.4 выше. Результат на Windows относится к
регистрации с заранее подготовленной пустой БД SQL Server.

## CREATEINFOBASE для кластера

Замер 06.10.2026. Задача: [#181](https://github.com/IngvarConsulting/v8-runner-rust/issues/181). Платформа 8.5.4.1878 (кластер в Docker linux/amd64 под эмуляцией на macOS, PostgreSQL 17.10).

Запуск с Mac: `1cv8 CREATEINFOBASE "<строка>" /Out <файл> /DisableStartupDialogs`. Каждый вызов — 11–13 с
(первый — 53 с). `/Out` — UTF-8 с BOM (`ef bb bf`). Лицензия для создания не потребовалась.

| Строка (относительно полной `Srvr;Ref;DBMS;DBSrvr;DB;DBUID;DBPwd;CrSQLDB=Y;Locale=ru`) | rc | `/Out` | Последствия |
| --- | --- | --- | --- |
| полная | 0 | `Создание информационной базы ("<вся строка соединения>") успешно завершено` | ИБ зарегистрирована, БД создана |
| без `Locale` (строка из задачи) | 1 | `Ошибка установки или изменения национальных настроек информационной базы` / `Порядок сортировки не поддерживается базой данных` | **БД создана и брошена** (16 таблиц), ИБ не зарегистрирована |
| без `Locale`, но `LANG=LC_ALL=ru_RU.UTF-8` | 1 | то же | то же |
| `Locale=en` | 1 | то же | то же |
| повтор после сбоя на ту же полусозданную БД | 1 | `Поколение информационной базы не найдено: db:head` | **ИБ зарегистрирована** на битую БД |
| без `DB` | 1 | `Неверные или отсутствующие параметры соединения, необходимые для создания информационной базы` | ничего |
| без `DBSrvr` | 1 | то же | ничего |
| без `DBMS` | 1 | `Неверные или отсутствующие параметры соединения с информационной базой` / `Неверный тип сервера баз данных: ''` | ничего |
| без `Ref` | 1 | `Неверные или отсутствующие параметры соединения с информационной базой` | ничего |
| без `DBPwd` | 1 | `Сервер баз данных не обнаружен` / `…fe_sendauth: no password supplied` | ничего |
| без `DBUID` | 1 | `Сервер баз данных не обнаружен` / `…пользователь "onec" не прошёл проверку подлинности (по паролю)` — подставлен пользователь ОС процесса сервера | ничего |
| без `CrSQLDB`, БД нет | 1 | `Сервер баз данных не обнаружен` / `…база данных "v8rm_m7" не существует` | ничего |
| `CrSQLDB=N`, БД нет | 1 | то же (`"v8rm_m8"`) | ничего |
| `CrSQLDB=Y`, пустая БД есть | 0 | «успешно завершено» | структура создана в существующей БД |
| `CrSQLDB=N`, пустая БД есть | 0 | «успешно завершено» | то же |
| `CrSQLDB=Y`, БД уже держит ИБ, новый `Ref` | 0 | «успешно завершено» | вторая ИБ на той же БД, конфигурация не тронута (поколение то же) |
| `Ref` уже зарегистрирован (любые `DB`, `CrSQLDB=Y` или `CrSQLDB=N`) | 1 | `Указанная информационная база уже существует.` | ничего; проверка идёт **до** аутентификации администратора |

`SchJobDn`: с `SchJobDn=Y` у базы `scheduled-jobs-deny : on`, без ключа — `off` (по `rac infobase info`);
`SchJobDn=N` отдельно не мерялся. `license-distribution` у созданной так базы — `deny`.

**`SUsr`/`SPwd`.** При пустом списке администраторов кластера не нужны. При непустом:

| Строка | rc | `/Out` |
| --- | --- | --- |
| без `SUsr/SPwd` | 1 | `Запрещено использование окон. Передан ключ DisableStartupDialogs.` (клиент хотел спросить пароль) |
| `SUsr` верный, `SPwd` неверный | 1 | `Администратор кластера не аутентифицирован. Создание информационной базы невозможно` / `Администратор кластера не аутентифицирован` |
| верные | 0 | «успешно завершено» |
| `SUsr` = администратор центрального сервера (не кластера) | 1 | как при неверном пароле |

Флаг `password-auth-from-localhost-only=yes` у администратора кластера этот путь с Mac (через проброс портов
Docker) не остановил. Администратор центрального сервера для `CREATEINFOBASE` не нужен.

**Утечка пароля.** Строка успеха в `/Out` повторяет всю строку соединения: `DBPwd` и `SPwd` попадают в файл
открытым текстом.

```sh
/opt/1cv8/8.5.4.1878/1cv8 CREATEINFOBASE \
  "Srvr=onec.localhost:1541;Ref=v8rm_x2;DBMS=PostgreSQL;DBSrvr=db;DB=v8rm_x2;DBUID=postgres;DBPwd=<пароль>;CrSQLDB=Y;SchJobDn=Y;Locale=ru" \
  /Out <файл> /DisableStartupDialogs
# с администратором кластера:
"…;CrSQLDB=Y;Locale=ru;SUsr=v8rm_cadm;SPwd=<пароль>"
```

**Вывод для #204.** Строка для кластера:
`Srvr=<host:port>;Ref=<ИБ>;DBMS=PostgreSQL;DBSrvr=<сервер СУБД>;DB=<БД>;DBUID=<польз.>;DBPwd=<пароль>;CrSQLDB=Y;Locale=<ru>[;SchJobDn=Y][;SUsr=…;SPwd=…]`
— `Locale` на практике обязателен, `DBUID` тоже (иначе берётся пользователь ОС сервера). «Создана» и «была»
различаются кодом лишь отчасти: «была» — rc=1 и текст `Указанная информационная база уже существует.`, но rc=1
дают и все прочие отказы, поэтому без разбора прозы (запрещено правилом) решение строится на предварительной
проверке — `rac infobase summary list` / `infobase info --name` до запуска; она работает без учётных данных только
при пустом списке администраторов кластера. Наличие БД СУБД `CREATEINFOBASE` не различает: `CrSQLDB=Y` и `=N`
одинаково принимают существующую БД, включая БД с чужой ИБ. Сбой создания может оставить в СУБД брошенную БД, а
повтор — зарегистрировать ИБ на неё; превью должно об этом предупреждать. `/Out` нельзя показывать и хранить как
есть — в нём пароли.

## Создание ИБ через RAC на Postgres Pro для 1С в Docker

29.12.2026, Windows x64, сервер 1С и RAC `8.3.27.2074`.
В [проверке #748](https://github.com/IngvarConsulting/v8-runner-rust/issues/748)
использовали новый контейнер Debian 12 (amd64) с пакетом
`postgrespro-1c-17-server 17.11-1.bookworm` и локалью `ru_RU.UTF-8`.

При подключении к `127.0.0.1` через опубликованный порт идентификатор из `pg_control_system()`
совпал с идентификатором внутри контейнера. Во временной БД из `template0`
команда `CREATE EXTENSION mchar` выполнилась успешно. Эту БД удалили.
Затем на том же адресе создали отдельную ИБ в кластере 1С.

```text
rac infobase create --create-database --cluster=<UUID> --name=<ИБ> --dbms=PostgreSQL --db-server="127.0.0.1 port=<порт>" --db-name=<БД> --db-user=postgres --db-pwd=<пароль> --locale=ru --scheduled-jobs-deny=on <адрес RAS>
```

RAC вернул UUID информационной базы и код выхода `0`. Подключение к созданной
БД по протоколу PostgreSQL прошло успешно.

В отдельной проверке без 1С сценарий отклонил обычный `postgres:17.11`
по имени пакета и обнаружил подмену порта по идентификатору сервера.
На экземпляре Postgres Pro без файла `mchar.control` команда
`CREATE EXTENSION mchar` завершилась ошибкой. В этих случаях RAC не вызывали.

### Сравнение способов подготовки образа для #748

30.12.2026, та же пара платформы и СУБД, Docker Engine 29.8.0, BuildKit 0.33.0.
В каждом полном прогоне создавали новый контейнер и отдельный кластер.
Сравнили загрузку четырёх пакетов в Python с последующим `COPY` (A),
загрузку через `ADD --checksum` в BuildKit (B) и выбор по сохранённому ID
локального образа (C). При отсутствии образа C выполнял сборку A.

| Вариант | Подготовка образа при пересборке, с | Полный цикл с пересборкой, с | Повторная подготовка, медиана, с | Полный повторный цикл, с |
|---|---:|---:|---:|---:|
| A | 67,37 | 155,57 | 4,57 | 85,73 |
| B | 33,39 | 116,63 | 3,29 | 102,57 |
| C | 38,07 | 123,83 | 0,19 | 85,87 |

В таблице по одному успешному полному прогону каждого типа. Время полного
цикла считали от начала подготовки образа до удаления контейнера, включая
проверку СУБД, запуск кластера, создание ИБ через RAC, подключение к БД
и остановку кластера. Медиану повторной подготовки считали по трём замерам,
в том числе двум без запуска 1С. При пересборке задавали `--no-cache`,
базовый образ уже был локальным. В первой попытке A после успешной проверки
`mchar` команда RAC вернула `4294967295` (полный цикл 108,93 с, подготовка
35,21 с). Причину не установили. В таблице для A приведена повторная пересборка.

В A при каждом повторе Python скачивал 10 285 132 байта пакетов. В B BuildKit
повторно использовал слои загрузки и установки. В C при наличии образа сборщик
не вызывали. Время установки зависимостей Debian и запуска 1С менялось между
прогонами. Эти замеры не устанавливают, какой вариант быстрее во всём цикле.

### Проверка адреса и очистки контейнера без 1С

Сценарий отклонил пакет `postgrespro-1c-17-server 17.11-1.trixie` при прямой
проверке. Когда в контейнере Bookworm задали `PGHOST` с адресом соседнего
сервера Trixie и указали порт Trixie на хосте, обе проверки идентификатора
обратились к Trixie. Расширение `mchar` там создалось. Прежняя проверка
разрешила переход к созданию ИБ. В этом опыте вызов 1С заменили счётчиком.

После сверки порта с публикацией Docker и запуска локального `psql` с чистым
окружением проверка отклонила чужой порт и приняла свой при том же `PGHOST`.
При попытке выполнить отсутствующую команду `docker run` вернул 127 и оставил
контейнер. При раздельных `docker create` и `docker start` сценарий удалил
контейнер после ошибки старта.

### Проверка итогового сценария с BuildKit

30.12.2026 на той же версии 1С проверили создание ИБ в новом и уже запущенном
контейнерах. В первой попытке на новом контейнере проверка `mchar` прошла,
но RAC вернул `4294967295` без сообщения о причине. В повторном прогоне
с записью вывода RAC получили UUID и код `0`, подключение к БД прошло.
Контрольный запуск штатной командой на новом контейнере завершился за 85,88 с
с кодом `0`. На уже запущенном контейнере RAC также вернул код `0`. После остановки
кластера контейнер продолжал работать. В нём остались только `postgres`,
`template0` и `template1`. Причину первого отказа RAC не установили.

### Очистка после тайм-аута соединения с PostgreSQL (#748)

30.12.2026, Windows x64, 1С 8.3.27.2074, Postgres Pro 17.11-1.bookworm.
В отдельном тестовом контейнере задали роли postgres `idle_session_timeout=8s`.
RAC создал ИБ с кодом 0. Пока работал кластер, PostgreSQL закрыл простаивающее
соединение. Попытка удалить БД через него завершилась ошибкой `IdleSessionTimeout`,
тестовая БД осталась в контейнере.

В повторном прогоне после остановки кластера открыли новое соединение
и сверили `system_identifier` с результатом предварительной проверки.
При том же тайм-ауте сценарий завершился за 66,85 с. Из нешаблонных баз
осталась только `postgres`. Контрольный запуск с новым контейнером занял
75,99 с. В обоих случаях RAC вернул 0, подключение к созданной БД прошло.
В отдельном тесте подставили другой ожидаемый идентификатор и подтвердили,
что сценарий отказался удалять БД.

## CREATEINFOBASE с DT-шаблоном в кластере

Замер 06.11.2026 для [#434](https://github.com/IngvarConsulting/v8-runner-rust/issues/434). Отдельный
кластер 1С 8.3.27.2074 на Windows, PostgreSQL 17.11 из пакета `postgrespro-1c-17-server`
`17.11-1.bookworm` в Docker. Локаль `ru_RU.UTF-8`, расширение PostgreSQL `mchar` доступно.
На файловой копии `DemoTrd` создано активное расширение `Lab434Extension`. Обоим способам
передали один и тот же снимок `/DumpIB` этой копии. Для каждого вызова создания задавали
`CrSQLDB=Y`, `SchJobDn=Y`, `Locale=ru`, пароль СУБД и отдельный пароль администратора кластера.

```text
1cv8 DESIGNER /F <копия> /N Администратор /DumpIB source.dt /Out <журнал> /DisableStartupDialogs /DisableStartupMessages /L ru
строка: Srvr=127.0.0.1:36141;Ref=<ИБ>;DBMS=PostgreSQL;DBSrvr="127.0.0.1 port=35432";DB=<БД>;DBUID=postgres;DBPwd=<пароль СУБД>;CrSQLDB=Y;SchJobDn=Y;Locale=ru;SUsr=<администратор кластера>;SPwd=<пароль кластера>
1cv8 CREATEINFOBASE <строка> /UseTemplate source.dt /Out <журнал> /DisableStartupDialogs
1cv8 CREATEINFOBASE <строка> /Out <журнал> /DisableStartupDialogs
1cv8 DESIGNER /S <сервер\ИБ> /RestoreIB source.dt /Out <журнал> /DisableStartupDialogs /DisableStartupMessages /L ru
1cv8 DESIGNER /S <сервер\ИБ> /N Администратор /DumpIB <копия.dt> /Out <журнал> /DisableStartupDialogs /DisableStartupMessages /L ru
```

Регистрацию, UUID и привязку к БД сверяли через `rac infobase summary list` и `rac infobase info`.
Наличие БД, её OID, таблицы и данные проверяли отдельно запросами PostgreSQL. Перед сравнением
успешно создали и выгрузили пустую контрольную базу на этом же стенде.

**Свободные `Ref` и БД.** `CREATEINFOBASE` + `/RestoreIB` дали `rc=0` на обоих шагах
(22,084 + 431,565 с, всего 453,649 с). Следующий отдельный вызов с `/UseTemplate` дал `rc=0`
за 445,470 с. Это одна последовательная пара прогонов. У обеих копий есть зарегистрированная ИБ
и отдельная БД с 8854 таблицами. У обеих `scheduled-jobs-deny: on`.

Повторный `/DumpIB` обеих копий дал `rc=0`. Все три файла различались по размеру и SHA-256.

| Образ | Байты | SHA-256 |
| --- | ---: | --- |
| Источник (файловая копия) | 969319306 | `c22cd091aa24763453158fc46796963868314ad3986c8b9ca1c65ceacbd22135` |
| Кластер, два шага | 961958299 | `3d57e049692d9855841bf54b5b5fb6765436572a0062f6908744e6b16478d8fe` |
| Кластер, `/UseTemplate` | 961962028 | `d21c7a6638b908d2d07d274395ddcf7a481ba4f77de42444bb3bcecbf708bab0` |

В двух кластерных копиях совпали число строк и MD5 строк в порядке `_idrref` для
`_reference356` (5169 строк) и `_document1661` (171 строка). Для каждой таблицы считали
`md5(string_agg(md5(row_to_json(t)::text), '' order by _idrref))`. `/DumpDBCfgList -AllExtensions`
во всех трёх ИБ перечислил `Lab434Extension`. SHA-256 `Configuration.xml` из
`/DumpConfigToFiles <каталог> -Extension Lab434Extension` совпал у источника и обеих копий.

**Занятый `Ref`, свободное имя БД.** Оба вызова `CREATEINFOBASE` вернули `rc=1` и сообщение
«Указанная информационная база уже существует». UUID, привязка, OID прежней БД и хеши
двух проверенных таблиц совпали до и после вызова. БД с новым именем не появилась.
Двухшаговый сценарий до `/RestoreIB` не дошёл.

**Свободный `Ref`, занятая непустая БД.** У каждого способа была своя БД с существующей ИБ
и контрольным значением в строке `_reference356`, отличным от снимка. Вызов с `/UseTemplate`
зарегистрировал вторую ИБ на прежней БД, затем вернул `rc=1` с ошибкой аутентификации
пользователя ИБ. UUID прежней ИБ и OID БД сохранились, контрольное значение осталось на месте.
Вызов шёл в указанной выше форме с учётными данными администратора кластера. В двухшаговом
варианте `CREATEINFOBASE` вернул `rc=0`, тоже зарегистрировал вторую ИБ на прежней БД
и сохранил контрольное значение. Затем `/RestoreIB` с `/N Администратор` на новом `Ref`
дал `rc=0`. Обе ИБ по-прежнему ссылались на ту же БД, UUID и OID сохранились, контрольное
значение исчезло. Хеши обеих проверенных таблиц совпали с хешами до установки метки.

**Усечённый `.dt`.** Взяли первые 484659653 байта того же образа. Перед каждым опытом
целевого `Ref` и БД не было. `/UseTemplate` вернул `rc=1`, `/Out` сообщил об ошибке формата
потока и о том, что созданная ИБ не содержит данных. Остались зарегистрированная ИБ и БД
с 72 таблицами, как в пустой контрольной базе. В двухшаговом варианте `CREATEINFOBASE`
вернул `rc=0`, `/RestoreIB` — `rc=1` с ошибкой формата потока. Остались зарегистрированная
ИБ и БД с 69 таблицами. В обеих БД после отказа отсутствовали таблицы справочников и документов
(`_reference<N>` и `_document<N>`).

**Пароли.** В `/Out` вызова с `/UseTemplate` оба пароля появились и при успехе, и при отказе
загрузки усечённого образа. В двухшаговом варианте их повторил успешный `CREATEINFOBASE`,
а `/RestoreIB` их не вывел. В опыте с занятой БД их повторил и отказ шаблона. При занятом `Ref`
обе формы отказали без паролей в `/Out`. Проверяли во временном каталоге стенда по двум различным
одноразовым значениям. Сохранили только признаки присутствия и текст с подстановками,
исходные файлы `/Out` удалили.

**Канал причины отказа.** Файловая база, 8.3.27.2342, образ обрезан наполовину:
`1cv8 CREATEINFOBASE File=<база> /UseTemplate <образ> /DisableStartupDialogs` вернул `rc=1` с пустыми
stdout и stderr. С `/Out` код тот же, потоки пусты, а файл называет ошибку формата потока и пишет
«Созданная ИБ не содержит данных». Кластер этим опытом не проверялся.

**Результат для #434.** Отказ шаблона оставляет и зарегистрированную ИБ, и БД, как и два шага.
На занятой БД шаблон сохранил данные, а `/RestoreIB` их заменил. Решение владельца: остаются два
шага (`INV.CLI.A-CLUSTER-COPY-IS-CREATED-IN-TWO-STEPS`), потому что причину сбоя шаблона сообщает
только `/Out`, а он повторяет пароли. Кластерные версии
8.3.24–8.3.26, другие СУБД и другие виды повреждения образа в этом замере не проверялись.

## Отмена у чужого агента и шлюза SSH

**Замер п. 1 на 8.3.27 — раздел «Разрыв сессии с агентом во время долгой команды».** Задача: [#296](https://github.com/IngvarConsulting/v8-runner-rust/issues/296).
Правило, которое ждёт ответа:
[INV.USE-CASES.AN-ATTACHED-AGENT-ANSWERS-CANCELLED-AFTER-ITS-COMMAND-ENDS](../../spec/rules/use-cases/an-attached-agent-answers-cancelled-after-its-command-ends.md).

Вопрос: снимает ли команду, которая выполняется на стороне агента, то, что раннер делает
при отмене вне критической фазы, — `common disconnect-ib` в той же shell-сессии, а за ним
закрытие канала и соединения SSH. Агентом, которого запускает сам раннер, это не
решается: его процесс раннер гасит и ждёт.

**Стенд.** Выброшенная копия файловой базы с конфигурацией, выгрузка которой идёт не меньше
минуты. Отдельно на каждом пути:

- агент Конфигуратора (`attached`): `1cv8 DESIGNER /F <база> /AgentMode /AgentPort <порт>
  /AgentSSHHostKeyAuto /AgentBaseDir <каталог>`, платформа 8.3.27 и 8.5.1;
- шлюз автономного сервера (`gate`): `ibsrv` с той же базой и включённым шлюзом SSH,
  платформа 8.3.27 и 8.5.1.

Команда — долгая и только читающая, такая, какую раннер снимает: `infobase-tools dump-ib
<файл>.dt`, отдельным прогоном `config dump-config-to-files <каталог>`.

**Прогон.** Клиент SSH — раннер с журналом обмена или любой клиент с пустым логином.

1. Открыть сессию, `options set --output-format json`, `common connect-ib`.
2. Отправить долгую команду, дождаться, пока файл `.dt` (каталог выгрузки) начнёт расти.
3. Вариант А: в ту же сессию, не дожидаясь ответа, отправить `common disconnect-ib` и
   сразу закрыть канал и соединение — так делает раннер: отмена уже стоит, и ответа на
   `disconnect-ib` он не ждёт. Вариант Б: сразу закрыть
   соединение без `disconnect-ib`. Вариант В (контроль): не трогать сессию до ответа.
4. Каждую секунду до конца контрольного прогона записывать размер `.dt` (число файлов
   каталога), загрузку процессора процессом `1cv8` или `ibsrv` и — из новой сессии —
   исход `common connect-ib`.

**Что записать.** Когда пришёл ответ на `disconnect-ib` и был ли он (сразу или после конца
выгрузки), рос ли файл после разрыва, когда новая сессия смогла подключиться к базе, цел ли
итоговый `.dt` (`ibcmd infobase restore` в ещё одну выброшенную копию).

**Как отличить.** Команда снята, если в пределах нескольких секунд после разрыва файл
перестаёт расти, процесс перестаёт грузить процессор, новая сессия подключается сразу, а
`.dt` неполон или удалён. Команда продолжается, если файл растёт до размера контрольного
прогона, новая сессия не получает базу до конца выгрузки, а `.dt` восстанавливается.
Ответ на `disconnect-ib` только после конца выгрузки значит, что shell исполняет команды по
очереди и разрыв, а не `disconnect-ib`, решает исход. Во втором случае раннер по решению
владельца не рвёт сессию, а ждёт ответа агента на текущую команду.

## Версия формата файла версий

Замер 07.10.2026. Задача: [#403](https://github.com/IngvarConsulting/v8-runner-rust/issues/403). Платформы
8.3.27.2074 и 8.5.4.1878, macOS, файловые базы с фикстурой `tests/fixtures/designer/configuration`.
`<W>` — рабочий каталог замера. Версия формата живёт в двух местах: атрибут `version` корня
`ConfigDumpInfo.xml` и тот же атрибут у `MetaDataObject` каждого XML-файла выгрузки.

**Что пишут исполнители.**

| платформа | Конфигуратор `/DumpConfigToFiles` | `ibcmd config export` | агент `config dump-config-to-files` |
| --- | --- | --- | --- |
| 8.3.27.2074 | 2.20 | 2.20 | 2.20 |
| 8.5.4.1306, 8.5.4.1683, 8.5.4.1878 | 2.22 (1878) | 2.22 | не мерено |

Выгрузки Конфигуратора, `ibcmd` и агента одной базы побайтно равны (`diff -rq` пуст), включая
`ConfigDumpInfo.xml`. `ibcmd config export info` пишет тот же `ConfigDumpInfo.xml` (`--out` —
каталог, не файл: путь к файлу даёт rc=255 «Файл не обнаружен '<out>/ConfigDumpInfo.xml'»; без
`--out` — в stdout). На 8.5.1.x стенда Конфигуратора и `ibcmd` нет — только тонкий клиент.

**Выгрузка по изменившемуся.** В копию выгрузки подставлялась версия в `ConfigDumpInfo.xml`;
файлы выгрузки — той же платформы. «Перезаписано» — файлы с новым временем изменения.

| версия в файле | Конфигуратор `-update` | `-update -force` | `ibcmd export --sync` | `--sync --force` | `-getChanges` / `export status` |
| --- | --- | --- | --- | --- | --- |
| своя (2.20 на 8.3.27, 2.22 на 8.5.4) | rc=0, обычная | — | rc=0 | — | обычный ответ |
| старше своей (2.10, 2.17, 2.19 на 8.3.27; 2.20, 2.21 на 8.5.4) | **rc=101**, ничего не перезаписано | rc=0, полная: все файлы, файл версий получает свою версию | rc=255 | rc=0, полная | **rc=0, пусто — «изменений нет»** |
| атрибута `version` нет | rc=101 | rc=0, полная | rc=255 | rc=0, полная | rc=0, пусто |
| новее своей (2.21, 2.99, 3.0 на 8.3.27; 2.23 на 8.5.4; настоящая выгрузка 8.5.4 на 8.3.27) | rc=1 | rc=1, `-force` не помогает | rc=255 | rc=255 | rc=1 / rc=255 |

Тексты. Старше: Конфигуратор — «Обновление XML выгрузки невозможно: версия формата платформы
отличается от версии формата выгрузки.» / «Для синхронизации необходимо выполнить полную
выгрузку.»; `ibcmd` — «Версия формат выгрузки и платформы не совпадают. Требуется
экспортировать конфигурацию полностью.». Новее: все — «Неизвестная версия формата <v>
загружаемого файла <путь>/ConfigDumpInfo.xml». Агент 8.3.27 отвечает теми же текстами, но оба
случая у него одного рода — `ConfigFilesError`; `--update --force` на старшей версии делает
полную выгрузку.

Главное: **код 101 у Конфигуратора — структурный признак «формат выгрузки старше платформы»**,
отличный от rc=1 «неизвестная, новее». У `ibcmd` оба случая — rc=255, различает их только проза.
**Прогноз не видит чужую старую версию**: `-getChanges` и `config export status` по файлу 2.17
отвечают «изменений нет», а следующий `-update` отказывает. Запись раздела «`-getChanges`» о
версии 2.17 («принят, обычный список») верна только для `-getChanges`: сам `-update` такой файл
не принимает.

**Загрузка из каталога с чужой версией** (`/LoadConfigFromFiles`, `-updateConfigDumpInfo`,
`ibcmd config import`; одинаково):

| вход | исход |
| --- | --- |
| версия новее только в `ConfigDumpInfo.xml` (2.21 на 8.3.27) | rc=0, загружено: версию файла версий загрузка не проверяет |
| версия новее во всех XML (2.21, 3.0; настоящая выгрузка 8.5.4 на 8.3.27) | Конфигуратор rc=1, `ibcmd` rc=255: «Неизвестная версия формата 2.22 загружаемого файла <путь>/Configuration.xml» |
| версия старше во всех XML (2.17 на 8.3.27; выгрузка 8.3.27 на 8.5.4) | rc=0, загружено |
| `ConfigDumpInfo.xml` нет | rc=0 |

`-updateConfigDumpInfo` переписывает `ConfigDumpInfo.xml` **в исходном каталоге** со своей
версией (2.21 → 2.20); без этого ключа загрузка каталог не трогает, `ibcmd config import`
тоже.

**`ibcmd config export` без `--sync`** (п. 4 задачи):

| каталог | без ключей | `--force` |
| --- | --- | --- |
| не существует или пуст | rc=0, полная выгрузка, каталог создаётся | так же |
| прежняя выгрузка или любые посторонние файлы | **rc=255, «Каталог <путь> не пуст.»**, ничего не тронуто | rc=255, то же: `--force` без `--sync` непустой каталог не принимает |

Конфигуратор `/DumpConfigToFiles` без `-update` в каталог с посторонними файлами выгружает
поверх, rc=0, посторонние файлы остаются.

**`ibcmd config export --sync`** (п. 5 задачи):

| каталог | `--sync` | `--sync --force` |
| --- | --- | --- |
| своя выгрузка, изменений нет | rc=0, ничего не перезаписано, посторонние файлы целы | rc=0, то же |
| нет `ConfigDumpInfo.xml` (каталог пуст, с выгрузкой без файла версий, с посторонними файлами) | rc=255, «В каталоге выгрузки отсутствует файл <путь>/ConfigDumpInfo.xml. Требуется экспортировать конфигурацию полностью.» | не мерено |
| каталога нет | rc=255, «Каталог <путь> не существует.» | не мерено |
| удалён объект в конфигурации (`export status` — `modified: all`) | **rc=255, «Требуется экспортировать конфигурацию полностью.»** | rc=0, полная |
| версия формата старше | rc=255 (см. выше) | rc=0, полная |

**`--sync --force`, переходя на полную выгрузку, очищает каталог целиком**: исчезают
посторонние файлы, скрытые каталоги, `.git` со всем содержимым, `.gitignore`, `README.md`.
Проверено и на старшей версии формата, и на удалении объекта. Конфигуратор в тех же случаях
(`-update` при `FullDump`, `-update -force` при старшей версии) переписывает только файлы
выгрузки и удаляет файлы удалённых объектов; `.git`, `.gitignore`, `README.md`, скрытые
каталоги и посторонние файлы остаются.

```text
1cv8 DESIGNER /F <W>/ib /DisableStartupDialogs /DisableStartupMessages /DumpConfigToFiles <W>/v/D2.17 -update [-force] /Out …
1cv8 DESIGNER /F <W>/ib … /DumpConfigToFiles <W>/v/Dg2.17 -update -getChanges <W>/out/ch.txt /Out …
1cv8 DESIGNER /F <W>/ibL … /LoadConfigFromFiles <W>/v/L_2.21_all [-updateConfigDumpInfo] /Out …
ibcmd config export --db-path=<W>/ib [--force] <W>/x/e_dump
ibcmd config export --sync [--force] --db-path=<W>/ib <W>/v/I2.17
ibcmd config export status --db-path=<W>/ib --base=<W>/v/Is2.17/ConfigDumpInfo.xml
ibcmd config export info --db-path=<W>/ib --out=<W>/infod
ibcmd config import --db-path=<W>/ibL <W>/v/L_2.21_all
```

**Вывод для потребителей.**

- Таблица «платформа → версия формата» (#214, `src/platform/dump_format.rs`): 8.3.27 → 2.20,
  8.5.4 → 2.22. Выгрузка по изменившемуся принимает **только свою** версию: старшая даёт отказ
  (rc=101 / rc=255), а не полную выгрузку; полную даёт только `-force` / `--sync --force`.
- Отказ загрузки по формату новее определяется версией в XML-файлах (`Configuration.xml`), а
  не в `ConfigDumpInfo.xml`: каталог с новой версией только в файле версий платформа
  загружает. Сверка раннера по `ConfigDumpInfo.xml` строже платформы, а без файла версий её
  нечем делать.
- Прогноз режима (#166) надо дополнять сверкой версии: по чужой старой версии
  `-getChanges` и `export status` отвечают «изменений нет».
- `ibcmd config export` без `--sync` в непустой каталог **всегда** отказывает: выгрузка
  `ibcmd` поверх каталога без файла версий (`config_export_over`, #217) так не работает;
  полная выгрузка `ibcmd` годится только в пустой каталог (как `config_export_full` в
  промежуточный).
- `ibcmd --sync` после удаления объекта отказывает, а не переходит на полную выгрузку, как
  Конфигуратор.
- `ibcmd config export --sync --force` в рабочем дереве уничтожает репозиторий. Раннер этого
  сочетания сейчас не строит; строить его по каталогу пользователя нельзя.

## Прогноз режима выгрузки: язык и словарь `export status`

Замер 07.10.2026. Задача: [#166](https://github.com/IngvarConsulting/v8-runner-rust/issues/166).
Продолжение раздела «Список изменений выгрузки: `-getChanges`». Сценарии на копиях файловой
базы: правка модуля (частичная загрузка `Module.bsl`), новый справочник (частичная загрузка
`Configuration.xml` и его XML), удалённый объект `Бот1`.

**`-getChanges` от языка не зависит.** Файл при `/L ru`, `/L en` и `/L de` побайтно один и тот
же в каждом сценарии (8.3.27): `New: Catalog.Справочник9`, `Modified: CommonModule.ОбщийМодуль1`,
`FullDump`, пусто (только BOM). Имена классов метаданных — английские, имена объектов — как в
конфигурации.

**Словарь `ibcmd config export status`** — одинаковый на 8.3.27.2074 и 8.5.4.1878, от `LANG`
и `LC_ALL` не зависит (побайтно):

| изменение | полная форма | `--short` |
| --- | --- | --- |
| новый объект | `added: Catalog.Справочник9` | `A: Catalog.Справочник9` |
| изменённый объект | `modified: CommonModule.ОбщийМодуль1` | `M: CommonModule.ОбщийМодуль1` |
| удалён объект (у Конфигуратора `FullDump`) | `modified: all` | `M: all` |
| изменений нет | пусто | пусто |

Ключ отделён от значения двоеточием и пробелом; записи `deleted` не встретилось. Код возврата
во всех случаях 0. С `--out` файл в UTF-8 с BOM и CRLF; без `--out` тот же список идёт в
stdout без BOM, строки через LF, stderr пуст. Порядок: сначала `added`, затем `modified` по
имени — как у `-getChanges`.

```text
1cv8 DESIGNER /F <W>/ibM /DisableStartupDialogs /DisableStartupMessages /L en /DumpConfigToFiles <W>/d0 -getChanges <W>/out/gc.txt /Out …
ibcmd config export status --db-path=<W>/ibM --base=<W>/d0/ConfigDumpInfo.xml [--short] [--out=<W>/out/st.txt]
```

**Вывод для потребителей.** Прогноз разбирается по ключу до двоеточия: `FullDump` у
Конфигуратора и значение `all` у ключа `modified` у `ibcmd` — «полная»; `New`/`Modified` и
`added`/`modified` — «по изменившемуся». Язык Конфигуратора закреплять не нужно. Версию формата
файла версий прогноз не проверяет (см. «Версия формата файла версий»).

## Сборка `make` во временной базе

Замер 07.10.2026. Задача: [#416](https://github.com/IngvarConsulting/v8-runner-rust/issues/416).
Платформа 8.3.27.2074, macOS. Командные строки — в той форме, которую строят
`src/use_cases/throwaway_infobase.rs` и `src/platform/{designer,ibcmd}.rs`. Каждый пакет
проверен: загружен `/LoadCfg` в чистую базу (`.cfe` — `-Extension Расширение1` в базу с
конфигурацией), выгружен `/DumpConfigToFiles` и сравнен с исходниками.

| сочетание | исход |
| --- | --- |
| 1. `CREATEINFOBASE File='<ib>'`, затем `DESIGNER /IBConnectionString File=<ib> /LoadConfigFromFiles <xml>` (без `-updateConfigDumpInfo` и `/UpdateDBCfg`), `/DumpCfg <f>.cf`; затем расширение `/LoadConfigFromFiles <xml_cfe> -Extension Расширение1`, `/DumpCfg <f>.cfe -Extension Расширение1` | все rc=0; `.cf` 114 987 байт, `.cfe` 6 164; содержимое равно исходникам |
| 2. `ibcmd infobase --data <d> --db-path <ib> create`, затем `ibcmd infobase --data <d> --db-path <ib> config import --out=<f> <xml>` для `.cf` и `.cfe` | все rc=0; `.cf` 116 029 байт, `.cfe` 6 824; содержимое равно исходникам; `<d>` получает `ipc-data log-data perf-data session-data temp users-data` |
| 3а. `/LoadExternalDataProcessorOrReportFromFiles <root.xml> <f>.epf` (и `.erf`) в базе из п. 1: конфигурация загружена, не применена | rc=0 |
| 3б. то же для обработки с реквизитом типа `CatalogRef.Справочник1` | rc=0; реквизит с этим типом есть в пакете (выгружен обратно `/DumpExternalDataProcessorOrReportToFiles`) |
| 3в. обработка с `CatalogRef.Справочник1` в пустой базе, без конфигурации | **rc=1**, «Неизвестное имя типа - CatalogRef.Справочник1» / «Ошибка загрузки документа.»; обработка без ссылочных типов там же — rc=0 |
| 4. Конфигуратор в базе, созданной `ibcmd infobase --data <d> --db-path <ib> create`: `/LoadConfigFromFiles`, `/DumpCfg`, расширение, внешняя обработка с `CatalogRef` | все rc=0; `.cf` по содержимому равен выгрузке; после Конфигуратора `ibcmd config import --out` в той же базе — rc=0 |

`CREATEINFOBASE` без `Locale` создаёт базу в локали системы: в протоколе
`File='…';Locale = "en_AU";`. Пакеты обоих путей не детерминированы по байтам (размеры
плавают), равенство — только по выгрузке, как в разделе «Сборка пакета из XML».

```text
1cv8 CREATEINFOBASE "File='<W>/m/ib1'" /Out …
1cv8 DESIGNER /DisableStartupDialogs /DisableStartupMessages /IBConnectionString File=<W>/m/ib1 /LoadConfigFromFiles <W>/src_cfg /Out …
1cv8 DESIGNER … /IBConnectionString File=<W>/m/ib1 /DumpCfg <W>/m/out/d.cf /Out …
1cv8 DESIGNER … /IBConnectionString File=<W>/m/ib1 /LoadExternalDataProcessorOrReportFromFiles <W>/m/extref/ВнешняяОбработка1.xml <W>/m/out/pref.epf /Out …
ibcmd infobase --data <W>/m/data2 --db-path <W>/m/ib2 create
ibcmd infobase --data <W>/m/data2 --db-path <W>/m/ib2 config import --out=<W>/m/out/i.cf <W>/src_cfg
```

**Вывод для потребителей.** Все четыре сочетания #416 подтверждены. Внешней обработке со
ссылками на объекты конфигурации основная конфигурация в базе нужна, применять её не нужно.
Конфигуратор работает в базе, созданной `ibcmd`, поэтому внешние наборы можно собирать и в
ней.

### `make` с пробелом в пути к базе сборки на Windows (#848)

01.12.2026, Windows x64, Конфигуратор 8.5.1.1529. Синтетический проект
`C:\tmp\v8-issue-848\Тестовый проект` содержал конфигурацию и расширение
`Probe848` в формате DESIGNER. Выбран `providers.make: designer`.
С `workPath` по умолчанию база создавалась в `.build/v8-runner/temp/build-infobase/ib`.

До исправления оба вызова `make` завершились кодом 4 (`platform_failure`):
`CREATEINFOBASE` создал базу, а `/LoadConfigFromFiles` для `main` получил
`/IBConnectionString File=<путь с пробелом>`. Конфигуратор вернул 1 и
«Неопределена информационная база». Контроль тех же исходников и команд
с абсолютным `workPath` без пробелов дал код 0 для обоих пакетов.

После передачи пути отдельным аргументом `/F` обе команды в том же проекте
с `workPath` по умолчанию завершились кодом 0. В квитанциях выбран `designer`.
Пакеты CF и CFE имели размер 75 431 и 4 008 байт соответственно.

```powershell
v8-runner --json-message make main --output out/after.cf
v8-runner --json-message make Probe848 --extension Probe848 --output out/after.cfe
```

Повтор `make Probe848 --extension Probe848 --full --output out/after-fresh.cfe`
с заново созданной сборочной базой также опубликовал CFE (4 008 байт).

## Признаки «есть непринятое» и «обновлено динамически»

Замер 07.10.2026. Задача: [#412](https://github.com/IngvarConsulting/v8-runner-rust/issues/412).
Платформа 8.3.27.2074 (признак непринятого — и 8.5.4.1878), macOS, копии файловой базы.

**Проба изнутри.** Внешняя обработка, запущенная `1cv8 ENTERPRISE /F <ib> /Execute <probe>.epf`,
пишет в файл значения `КонфигурацияИзменена()` и
`КонфигурацияБазыДанныхИзмененаДинамически()` и завершает сеанс (около 7 с на запуск).
**Снаружи** — `ibcmd infobase --data <d> --db-path <ib> config save <f>` против `config save
--db <f>` (около 6 с на вызов). `config save` детерминирован: два вызова дают одни и те же
байты, `--db` тоже, а Конфигуратор `/DumpCfg` и `/DumpDBCfg` дают те же байты, что `ibcmd`.

| состояние базы | `КонфигурацияИзменена()` | `…ИзмененаДинамически()` в новом сеансе | `save` = `save --db` |
| --- | --- | --- | --- |
| применена (`/UpdateDBCfg`) | false | false | да |
| частичная загрузка модуля без применения | true | false | нет |
| полная загрузка того же дерева без применения | true | false | нет |
| правка модуля и обратная правка, без применения | true | false | нет |
| непринятое, затем `ibcmd config reset` | false | false | да |
| `ibcmd config apply --dynamic=force` | false | **false** | да |
| динамическое применение, затем новое непринятое | true | false | нет |
| динамическое, затем `apply --dynamic=disable` | false | false | да |
| `/UpdateDBCfg -Dynamic+` и `-Dynamic-` | false | false | да |

На 8.5.4: принятая база — три `save` (два основных, один `--db`) побайтно равны; после
частичной загрузки без применения основная отличается, `--db` прежняя.

**Динамическое обновление снаружи не видно.** `КонфигурацияБазыДанныхИзмененаДинамически()`
относится к сеансу: сеанс, открытый до `ibcmd config apply --dynamic=force` (применение при
открытом сеансе файловой базы — rc=0), через 25 с получает `true`, а любой новый сеанс —
`false`. Идентификатор поколения после динамического и обычного применения одного вида (32
hex и `00000000`), сохранённые `.cf` основной и `--db` после динамического применения равны.
Постоянного признака «база обновлена динамически» в базе не нашлось ни у одного исполнителя.
Агент не мерен.

```text
1cv8 ENTERPRISE /F <W>/q/s1 /DisableStartupDialogs /DisableStartupMessages /Execute <W>/q/probe.epf
ibcmd infobase --data <W>/q/data --db-path <W>/q/s1 config save <W>/q/s1m.cf
ibcmd infobase --data <W>/q/data --db-path <W>/q/s1 config save --db <W>/q/s1d.cf
ibcmd infobase --data <W>/q/data --db-path <W>/q/ib config apply --force --dynamic=force
1cv8 DESIGNER /F <W>/q/s0 … /DumpCfg <W>/q/s0_dc1.cf | /DumpDBCfg <W>/q/s0_ddb1.cf
```

**Вывод для потребителей.** «Есть непринятое» (#216, `status --deep`) — структурный признак
есть: побайтное неравенство `config save` и `config save --db` (`/DumpCfg` и `/DumpDBCfg` у
Конфигуратора). Во всех девяти состояниях он совпал с `КонфигурацияИзменена()`, включая
загрузку того же содержимого — это «записано, но не применено», а не «отличается по смыслу».
Цена — два сохранения базы. «Обновлено динамически» как состояние базы платформа наружу не
отдаёт: признак есть только внутри сеанса, начатого до обновления.

## `ibcmd-rs` 0.4.0: сборка и разборка пакетов без платформы

Замер 07.10.2026. Задача: [#413](https://github.com/IngvarConsulting/v8-runner-rust/issues/413).
Выпуск `v0.4.0` из `github.com/Untru/ibcmd-rs`, архив `ibcmd-rs-0.4.0-x86_64-unknown-linux-gnu.zip`
(SHA-256 `f9b892cb…888db5` совпал с опубликованным). Запуск — контейнер `ubuntu:24.04`
linux/amd64 под эмуляцией на macOS, без сети. Входы — выгрузка 8.3.27.2074 той же фикстуры
`tests/fixtures/designer/*` и пакеты, собранные платформой (раздел «Сборка `make` во временной
базе»).

**Распространение.** Сборки есть только для Windows x64 и Linux x64; для macOS и arm64 сборок
нет. Linux-сборке нужна glibc ≥ 2.39: в Ubuntu 22.04 (glibc 2.35, образы стенда) она не
запускается — «version `GLIBC_2.39' not found». **Лицензии нет**: в репозитории нет файла
лицензии, GitHub лицензию не определяет (404), у `Cargo.toml` и SBOM выпуска поле лицензии
пусто. Сам README называет проект экспериментом до версии 1.0.

**CLI.** `ibcmd-rs --version` → `ibcmd-rs 0.4.0`. Сборка `.cf` из XML —
`cf bootstrap [--platform <8.3.27|8.5.1|сборка>] <каталог> <файл>`; существующий файл не
перезаписывается. Разборка — `cf export [--platform …] <файл> <каталог>`, тип пакета
определяется сам. Ответ — JSON в stdout при успехе и в stderr при отказе (`ok`, `errors[]` с
`code`, `message`, `element`). Коды: 0 — успех, 2 — отказ сборки и ошибка командной строки
(clap); код 1 «не поддерживается» в замере не встретился. Ключа `--base-free`, описанного в
README и `docs/COMMANDS.md` ветки `master`, у выпуска 0.4.0 нет: «unexpected argument
'--base-free'», rc=2.

**Сборка `.cf` из XML не работает на фикстуре.** `cf bootstrap` на дереве, которое выгрузила
сама платформа 8.3.27.2074 (`--platform` не задан, `8.3.27` или `8.3.27.2214` — одинаково),
отказывает с rc=2 до записи файла. Ниже — объекты, на которых он отказывал, если по очереди
убирать каждый следующий:

| объект | отказ |
| --- | --- |
| регистры бухгалтерии, накопления и расчёта, бизнес-процесс, справочник, планы счетов, видов расчёта и видов характеристик | `bootstrap_compile_failed`: `InvalidEnvelope("business object property inventory is not exact")` |
| бот, общий реквизит, общая форма, общий макет | `uses unsupported family \`Bot\`` (`CommonAttribute`, `CommonForm`, `CommonTemplate`) |
| `Configuration.xml` после удаления объектов | `Missing("uuid")` |

Обычный справочник из выгрузки 8.3.27.2074 не собирается. `.cfe` и `.epf` тем же
`bootstrap` не мерили: сборка основной конфигурации не прошла.

**Разборка пакета в XML работает частично.** `cf export` пакетов, собранных платформой:

| пакет | rc | итог |
| --- | --- | --- |
| `.cfe` (`Расширение1`) | 0 | дерево равно исходникам, кроме `ConfigDumpInfo.xml` |
| `.epf`, в том числе с реквизитом `CatalogRef.Справочник1`; `.erf` | 0 | побайтно равно выгрузке платформы `/DumpExternalDataProcessorOrReportToFiles` |
| `.cf` фикстуры | **0, `ok: true`** | 47 файлов из 51: нет `ChartsOfAccounts`, `ChartsOfCalculationTypes`, `FilterCriteria`, `WebSocketClients`; в `Configuration.xml` нет `ChildObjects`; ещё 7 файлов отличаются. Пропуски видны только в `export.storage.entries[]` (`disposition: "opaque"`, `message: "… not written …"`; итог `supported: 46, opaque: 7, failed: 0`). Ни код возврата, ни `ok`, ни `errors` о них не говорят |

```text
docker run --rm --platform linux/amd64 --network none -v <S>:/s ubuntu:24.04 /s/irs/x/ibcmd-rs-0.4.0-x86_64-unknown-linux-gnu/ibcmd-rs …
ibcmd-rs cf bootstrap [--platform 8.3.27] /s/w/d0 /s/irs/out/b.cf        # rc=2
ibcmd-rs cf bootstrap --base-free --platform 8.3.27 /s/w/d0 /s/irs/out/b.cf   # rc=2, нет ключа
ibcmd-rs cf export --platform 8.3.27 /s/irs/out/d.cf /s/irs/out/x_d.cf    # rc=0, 7 элементов opaque
ibcmd-rs cf export --platform 8.3.27 /s/irs/out/p.epf /s/irs/out/x_p.epf  # rc=0, равно платформе
```

**Вывод для потребителей.** Адаптер `make` через `ibcmd-rs` (#413) на выпуске 0.4.0 строить не
на чем: сборка `.cf` из XML отказывает на обычной конфигурации 8.3.27.2074, ключ `--base-free`
не выпущен. В `convert` пакет → XML (#236) годятся `.cfe`, `.epf` и `.erf`. Разборку `.cf`
раннеру без своей проверки полноты принимать нельзя: неполное дерево приходит с rc=0 и
`ok: true`, пропуски названы только в `opaque`. Без лицензии `tools download ibcmd-rs` и
распространение исключены; остаётся путь к утилите из настроек. Windows и macOS не мерены:
macOS-сборки нет, Windows на стенде нет.

**Перепроверка на `master` ibcmd-rs** (`e382f21`, 02.10.2026; собран `cargo build --release` на
macOS arm64 за 2 мин; сам называет себя `0.4.0`). `cf bootstrap --base-free --platform 8.3.27`:

| вход | исход |
| --- | --- |
| выгрузка фикстуры 8.3.27.2074 целиком | rc=2, `base_free_compile_failed`, четыре строки: `WebSocketClient` не знает ни `Configuration.xml`, ни сам объект; «no base-free compiler for ExternalDataSource yet»; право роли `ExclusiveModeTerminationAtSessionStart` — «unknown right» |
| то же без WebSocket-клиента, внешнего источника данных и этого права | rc=0. `.cf` платформа загружает (`/LoadCfg`) и применяет (`/UpdateDBCfg`), её выгрузка совпадает с деревом файл в файл |
| XML расширения | rc=0, `ok: true`, но `/LoadCfg -Extension` отвечает rc=1 «Ожидается файл расширения конфигурации». У пакета `storage_version` 5 и корень `root`/`version`/`versions`; у `.cfe` Конфигуратора — 6 и `configinfo` |
| XML внешней обработки | rc=2, ищет `Configuration.xml`: сборки `.epf`/`.erf` из XML нет |

`cf export` на `master` даёт то же, что 0.4.0: `.cf` неполон при `ok: true`, `.cfe`, `.epf` и
`.erf` выгружаются верно. Задачи автору — Untru/ibcmd-rs#432–#442; решение владельца —
встраивание ждёт выпуска с исправлениями (#413).

## `ibcmd-rs` 0.4.1: приёмка опубликованных архивов для `make` и `convert`

Замер 17.11.2026 для [#413](https://github.com/IngvarConsulting/v8-runner-rust/issues/413).
Архивы [релиза `v0.4.1`](https://github.com/Untru/ibcmd-rs/releases/tag/v0.4.1),
коммит `4c7c03b`. SHA-256 совпали с опубликованными `.sha256` и с digest в GitHub Releases.
Linux-архив повторно проверен через `sha256sum -c` на Linux x86-64 с glibc 2.39.
В [теге](https://github.com/Untru/ibcmd-rs/blob/v0.4.1/LICENSE) и в обоих архивах есть MIT `LICENSE`.

| архив | SHA-256 |
| --- | --- |
| `ibcmd-rs-0.4.1-x86_64-pc-windows-msvc.zip` | `c72a7104df54d574043cefafd099a005f2e257df581d769fb1b894a2efa09212` |
| `ibcmd-rs-0.4.1-x86_64-unknown-linux-gnu.zip` | `5ca39dba907188cf355da3e5e0a80d1c6ad925d55a68e9e523d2a87a4357bb1c` |

**Сборка.** `--version` на обеих ОС возвращает `ibcmd-rs 0.4.1`. Входы получены штатным
Конфигуратором 8.3.27.2074 из `tests/fixtures/designer/{configuration,extension,external}`
в новых временных файловых базах. Основная конфигурация включала WebSocket-клиент,
внешний источник данных и право `ExclusiveModeTerminationAtSessionStart`. На обеих ОС
`cf bootstrap --base-free --platform 8.3.27 <xml> <pkg>` создал `.cf` и `.cfe` с rc=0 и
JSON в stdout. Несуществующий каталог дал rc=2 и `bootstrap_package_invalid` в JSON в stderr.
Неизвестный ключ дал rc=2 и текстовую ошибку разбора CLI в stderr.

Пакеты, собранные обоими бинарниками, загружены `/LoadCfg` и применены `/UpdateDBCfg`
на Windows с 1С 8.3.27.2074. Для `.cfe` оба вызова с `-Extension Расширение1`.
Все операции вернули rc=0. Выгрузка применённого состояния `/DumpConfigToFiles … -db`
совпала с контрольной побайтно: 50 файлов CF и 5 файлов CFE без `ConfigDumpInfo.xml`.
На Linux пакеты, собранные Linux-бинарником, загружены и применены в новой файловой базе
1С 8.3.27.2342. Конфигуратор запущен из сессии `victor` через `sudo` и `xvfb-run -a`.
Все операции вернули rc=0. Выгрузка применённого состояния совпала с той же контрольной
выгрузкой побайтно: 50 файлов CF и 5 файлов CFE без `ConfigDumpInfo.xml`.

**Строгий экспорт.** Один и тот же набор штатных пакетов 8.3.27.2074 проверен обоими
бинарниками с `--fail-on-opaque`. Указано число выгруженных файлов без `ConfigDumpInfo.xml`.
В каждом случае дерево побайтно совпало со штатной выгрузкой, включая состав путей.

| пакет | rc Windows / Linux | XML-файлов |
| --- | --- | --- |
| `.cf` | 2 / 2 | 50 |
| `.cfe` (`Расширение1`) | 0 / 0 | 5 |
| `.epf` | 2 / 2 | 3 |
| `.epf` с `CatalogRef.Справочник1` | 2 / 2 | 3 |
| `.erf` | 2 / 2 | 3 |

При отказе JSON в stderr содержит `ok: false` и `opaque_export_refused`. В
`export.storage.entries` ровно три записи с `disposition: "opaque"`: `root`, `version`,
`versions`, причина `no legacy family decoder recognized this storage entry`.
Файлы при этом остаются в выходном каталоге. Строгий экспорт собранных `ibcmd-rs` пакетов
на обеих ОС дал те же коды: rc=2 для `.cf`, rc=0 для `.cfe`. На Windows экспорт контрольных
CF, EPF и ERF без `--fail-on-opaque` вернул rc=0 с теми же тремя `opaque`.

```text
1cv8 CREATEINFOBASE "File=<scratch>"
1cv8 DESIGNER /F <scratch> /LoadConfigFromFiles tests/fixtures/designer/configuration
1cv8 DESIGNER /F <scratch> /UpdateDBCfg
1cv8 DESIGNER /F <scratch> /DumpCfg native.cf
1cv8 DESIGNER /F <scratch> /DumpConfigToFiles native-xml
ibcmd-rs cf bootstrap --base-free --platform 8.3.27 native-xml built.cf
ibcmd-rs cf export --platform 8.3.27 --fail-on-opaque native.cf exported-xml
```

Последняя команда возвращает rc=2 на штатном CF. Потери XML на проверенных пакетах не
обнаружены. Строгий прогон матрицы не пройден: корректные CF, EPF и ERF отклонены.

## Выгрузка EPF/ERF в пустой файловой базе

Замер 30.11.2026 на Windows, платформа 8.3.27.2490, задача [#835](https://github.com/IngvarConsulting/v8-runner-rust/issues/835).
Для EPF и ERF с модулем, формой и макетом сравнили выгрузки одного и того же бинарника
в пустой файловой базе и в отдельной копии БСП 3.1, использованной при сборке.

```text
1cv8 DESIGNER /F <база> /DisableStartupDialogs /DisableStartupMessages /DumpExternalDataProcessorOrReportToFiles <каталог>/External.xml <бинарник> /Out <журнал>
```

Во всех четырёх случаях код возврата 0. Внутренние имена в XML — `ВнешняяОбработка1`
и `ВнешнийОтчет1`, входные файлы — `renamed.epf` и `renamed.erf`. Дочерние файлы лежат
в каталоге `External/`, имя которого совпадает с именем выходного XML без расширения.
Для каждого объекта выгружено семь файлов. В `External/Forms/Форма/Ext/Form.xml` тип
реквизита `Пользователь` при выгрузке на копии БСП — `cfg:CatalogRef.Пользователи`,
при выгрузке на пустой базе — `xs:string`. Это произошло у обоих бинарников.
По одной описи выгрузки определить такую замену нельзя.

Бинарники, XML одной формы в обоих контекстах и полные квитанции CLI для Unica сохранены
в [фикстурах замера](../../tests/fixtures/convert-external/). Выгрузки раннером заняли
4136 мс для EPF и 3363 мс для ERF. Во всех четырёх квитанциях (предпросмотр и исполнение)
присутствует предупреждение `external_reference_types_may_change`.

| Бинарник | SHA-256 входных байтов |
| --- | --- |
| EPF | `8cd14d5e3d9434d4a6a4561779db690adf60b69fbd9278d4a6c1c5da2af1153b` |
| ERF | `0dd5f29e5df37464a83e821d1593e73d099f05b4807c156216f915fbdcbf0310` |

## Разбор пакета `convert` во временной базе

Замер 08.10.2026. Задача: [#416](https://github.com/IngvarConsulting/v8-runner-rust/issues/416)
(правило `INV.USE-CASES.CONVERT-SEQUENCES-ARE-MEASURED-ON-A-LIVE-PLATFORM`). Платформа
8.3.27.2074, macOS. Командная строка — в форме `IbcmdDsl::config_export_file`:

```text
ibcmd infobase --data <W>/cv/d --db-path <W>/cv/ib create                                    # rc=0
ibcmd config --data <W>/cv/d --db-path <W>/cv/ib export --file=<пакет> <каталог>              # rc=0, ~4,6 с
```

| пакет | исход |
| --- | --- |
| `.cf`, собранный Конфигуратором (`/DumpCfg`) или `ibcmd config import --out` | rc=0; XML по содержимому равен выгрузке Конфигуратора той же конфигурации (`diff -rq` без `ConfigDumpInfo.xml` пуст); `ConfigDumpInfo.xml` версии 2.20 отличается только `configVersion` |
| `.cfe` (`Расширение1`) обоих сборщиков | rc=0; XML равен исходникам расширения; **`ConfigDumpInfo.xml` не пишется** |

База после разбора остаётся пустой: `config generation-id` — сорок нулей. В stdout —
`[INFO] Экспорт конфигурации в XML...` / `…успешно завершен`, stderr пуст.

**Вывод для потребителей.** Форма, которую строит раннер, работает на свежей пустой базе
для обоих видов пакета. XML расширения, разобранный из `.cfe`, приходит без файла версий:
выгрузка по изменившемуся по нему невозможна, следующая выгрузка этого набора будет полной.

## Прогноз режима у расширения и у агента

Замер 08.10.2026. Задача: [#166](https://github.com/IngvarConsulting/v8-runner-rust/issues/166). Платформа
8.3.27.2074, macOS; продолжение раздела «Прогноз режима выгрузки: язык и словарь».

**Расширение** (`Расширение1`, загружено и применено): правка свойства параметра сеанса
частичной загрузкой, затем удаление этого объекта из `Configuration.xml` расширения.

| вызов | без изменений | правка объекта | удаление объекта |
| --- | --- | --- | --- |
| `/DumpConfigToFiles <dir> -Extension Расширение1 -update -getChanges <f>` | rc=0, пусто (BOM) | `Modified: SessionParameter.Расш1_ПараметрСеанса1` | `FullDump` |
| `ibcmd config export status --extension=Расширение1 --base=<dir>/ConfigDumpInfo.xml` | rc=0, пусто | `modified: SessionParameter.Расш1_ПараметрСеанса1` | `modified: all` |
| `ibcmd config export --extension=Расширение1 --sync <dir>` после удаления | | | **rc=255**, «Требуется экспортировать конфигурацию полностью.» |

Словарь тот же, что у основной конфигурации; отказ `--sync` после удаления (#424) касается и
расширений.

**Агент** (`1cv8 DESIGNER /AgentMode`, сессия `options set --output-format json`,
`common connect-ib`). Пути — относительно каталога пользователя агента:

| команда | ответ | файл списка |
| --- | --- | --- |
| `config dump-config-to-files --dir dA --update --get-changes chA.txt` (правка модуля) | `{"type": "success"}` | `Modified: CommonModule.ОбщийМодуль1` / `Modified: CommonModule.ОбщийМодуль1.Module` |
| то же без `--update` | `success` | тот же список |
| то же, удалён объект | `success` | `FullDump` |
| `--dir nodir --update --get-changes chN.txt` (каталога нет) | `{"type": "error", "error-type": "ConfigFilesError", "message": "Не удалось найти файл версий - …"}` | не создаётся |

С `--get-changes` агент, как и пакетный Конфигуратор, ничего не выгружает: время изменения
файлов каталога прежнее. Формат файла списка тот же: UTF-8 с BOM, CRLF, `New:`/`Modified:`/`FullDump`.

**Вывод для потребителей.** Прогноз режима доступен у всех трёх исполнителей — Конфигуратора,
агента и `ibcmd` — и для основной конфигурации, и для расширения, одним словарём на
исполнителя.

## Признак непринятого у расширения

Замер 08.10.2026. Задача: [#412](https://github.com/IngvarConsulting/v8-runner-rust/issues/412).
Платформа 8.3.27.2074, macOS; продолжение раздела «Признаки „есть непринятое“ и „обновлено
динамически“». Расширение `Расширение1` в файловой базе.

| состояние | `ibcmd config save --extension` ×2 | `… --db` | `/DumpCfg -Extension` ×2 | `/DumpDBCfg -Extension` |
| --- | --- | --- | --- | --- |
| применено | равны между собой и с `--db` | — | равны между собой и с `/DumpDBCfg` | — |
| полная загрузка расширения без `/UpdateDBCfg` | **разные при каждом вызове** | прежнее | **разные при каждом вызове** | прежнее |
| после `/UpdateDBCfg -Extension` | снова равны между собой и с `--db` | | равны | |

Сохранение непринятого расширения не детерминировано, но всегда отличается от сохранения
конфигурации базы данных; у применённого обе стороны равны побайтно. Признак «сохранение ≠
сохранение `--db`» поэтому держится и для расширения.

Повтор на Windows x64, 02.12.2026, 8.5.4.2028, файловая копия стенда YaXUnit [#32](https://github.com/IngvarConsulting/v8-runner-rust/issues/32).
После `pull --force` и отдельного успешного `apply --source-set` через `ibcmd`
официальный v0.19.9 всё ещё показывал `status --deep` → `unapplied: true` для `Tests`
и `YAXUNIT`. Для основной конфигурации на той же базе он показывал `unapplied: false`.
`ibcmd infobase config extension list` сообщил активные расширения и те же 20-байтные
`hash-sum`, что и сохранённые поколения (`4f88d1ff03a218c3647933a48f300e7a748e0dc8` и
`96b6b806b32510d855f65aea32ede490a0ddb282`). Одного различия сохранений для этой пары
расширений на этой платформе недостаточно, чтобы подтвердить непринятое.

## Первый запуск YaXUnit в новой файловой ИБ

Windows x64, 1С 8.5.4.2028, YaXUnit 25.12, расходная файловая ИБ с наборами
`main → YaXUnit → Tests`. Нативный `ibcmd` применил три набора. Оба расширения
появились активными с `safe-mode: yes` и `unsafe-action-protection: yes`.
Поколения проверены обычной защищённой подготовкой YaXUnit. Все три шага
`prepare_source_set` вернули `skipped`.

При `RunUnitTests=<путь>` YaXUnit сообщил, что безопасный режим запрещает чтение
файла параметров. JUnit не появился. После `ibcmd infobase config extension update
--name=YAXUNIT --safe-mode=no` на этой же расходной ИБ защищённая подготовка снова
пропустила все три набора и получила JUnit 1/1. Безопасный режим `Tests` и защита
от опасных действий обоих расширений остались включены.

## Когда меняются журналы выгрузки и импорта [#172](https://github.com/IngvarConsulting/v8-runner-rust/issues/172)

При успешной выгрузке УТ Конфигуратор записал предупреждение в `/Out` ещё во время
работы. Затем почти 163 секунды размер и время изменения файла оставались прежними.
По молчанию журнала в течение 46 секунд нельзя отличить зависание от штатной выгрузки.

### Выгрузка УТ

20.12.2026, Windows x64, 1С 8.3.27.2490, отдельная файловая копия УТ 11.6.1.61.
Команды запускали напрямую, последовательно, в пустые каталоги.

```text
1cv8 DESIGNER /F <copy> /N <user> /DisableStartupDialogs /DisableStartupMessages /Out <log> /DumpConfigToFiles <xml>
ibcmd infobase config export --data=<data> --db-path=<copy> --user=<user> --password= <export>
```

Раз в секунду по монотонным часам снимали размер и `mtime` файла `/Out` и копий
потоков. stdout и stderr читали параллельно и сразу писали в разные файлы без
буферизации. После выхода и закрытия каналов повторяли замер. В таблице указана
первая выборка с новым размером, округлённая до секунды. В тех же выборках
менялся `mtime`. Отдельных обновлений `mtime` не видели. Для потоков измеряли
момент записи копии.

| Процесс и источник | Наблюдения от запуска, с → байты | Последний опрос до выхода, с | Итог, с |
| --- | --- | ---: | --- |
| Конфигуратор, `/Out` | до 8 включительно файла нет, 9 → 0, 17 → 2 413 | 180 | 180,897, код 0 |
| ibcmd, stdout | 0 → 0, 5 → 58, 55 → 145 | 55 | 55,298, код 0 |

Финальные размеры совпали с последними наблюдениями до выхода. stderr обоих
процессов и stdout Конфигуратора остались пустыми. В каждой выгрузке по 51 536
файлов. Между сообщениями ibcmd о начале и завершении экспорта прошло около
50 секунд. Импорт УТ в EDT не завершён.

### Импорт в EDT на другой конфигурации

21.12.2026, Windows x64, EDT 2026.2.2.21, «Бухгалтерия для Казахстана» 3.0.75.1.
Для импорта 25 327 файлов XML-выгрузки использовали новую рабочую область
и пустой каталог проекта. Потоки измеряли тем же способом.

```text
1cedtcli -v -data <ws> -timeout 1800 -command import --configuration-files <xml> --project <project>/configuration --version 8.3.27.2342
```

В первой выборке оба потока пусты. На 9-й секунде в stdout появилась команда
импорта (244 байта). До выхода процесса и при заключительном опросе размер
и `mtime` копии больше не менялись. stderr остался пустым. Всего 53 выборки.
Импорт завершился за 51,5 с с кодом 0. В созданном проекте
проверены `.project`, имя и версия конфигурации в `Configuration.mdo`.
В этом прогоне EDT не сообщал о ходе импорта.

## Выгрузка агента против выгрузки Конфигуратора

Замер 08.10.2026. Задача: [#420](https://github.com/IngvarConsulting/v8-runner-rust/issues/420). Платформа
8.3.27.2074, macOS 27.0 (arm64). Файловая база с фикстурой `tests/fixtures/designer/configuration`
(`/LoadConfigFromFiles … /UpdateDBCfg`). Агент и пакетный Конфигуратор работали с одной базой
по очереди: агент закрыт до пакетного запуска. `<W>` — рабочий каталог замера, `<U>` —
каталог пользователя агента (`<W>/abase/0` по `agentbasedir.json`).

```text
1cv8 DESIGNER /IBConnectionString File=<W>/ib /AgentMode /AgentPort <свободный> /AgentListenAddress 127.0.0.1 /AgentSSHHostKey <W>/key /AgentBaseDir <W>/abase
  options set --output-format json
  common connect-ib
  config dump-config-to-files --dir=adump
  config dump-cfg --file=a.cf
1cv8 DESIGNER /F <W>/ib /DisableStartupDialogs /DisableStartupMessages /DumpConfigToFiles <W>/bdump /Out …
1cv8 DESIGNER /F <W>/ib /DisableStartupDialogs /DisableStartupMessages /DumpCfg <W>/b.cf /Out …
diff -rq <U>/adump <W>/bdump
cmp <U>/a.cf <W>/b.cf
```

| что сравнивали | 8.3.27.2074 |
| --- | --- |
| `config dump-config-to-files` и `/DumpConfigToFiles`, фикстура | 51 и 51 файл, `diff -rq` пуст, включая `ConfigDumpInfo.xml` |
| то же, большая конфигурация (фикстура и 10 000 общих модулей, 20 051 файл; три выгрузки агента из раздела о разрыве сессии) | `diff -rq` пуст |
| `config dump-cfg` и `/DumpCfg` | оба по 114 999 байт, `cmp` без расхождений: пакеты равны побайтно |

**Список расхождений пуст.** Раздел «Версия формата файла версий» уже записал равенство
выгрузок файлов на 8.3.27; этот замер добавляет пакет `.cf` и большую конфигурацию.
Агенту 8.5.4.1878 пакетный Конфигуратор не нашёл лицензии («Не найдена лицензия. Не обнаружен
ключ защиты программы или полученная программная лицензия!»), агент 8.5.4 при этом отвергал
вход по SSH; сравнение на 8.5.4 не мерено.

Попутно к п. 3 задачи: в этих сессиях после `options set --output-format json` каждый ответ
пришёл JSON-массивом. Отказ разбора (`config dump-cfg` без `--file`) — один массив: сообщения
`log` со справкой и последним `{"type": "error", "error-type": "CommandFormatError",
"message": "Неверный формат команды:Ошибка разбора параметра: file"}`. За 81 с выгрузки
20 051 файла до массива ответа агент не прислал ни байта. Вне массивов — только баннер
`1C:Enterprise 8.3 1C Designer Shell …` и приглашение `designer> ` после каждого массива, пока
его не выключили `--show-prompt=no`. Что агент печатает при разрыве сессии, клиент увидеть не
может; п. 3 этим не закрыт.

### Повторный замер на 8.5.4

Замер 06.11.2026, Windows 11 (сборка 26100), 1С 8.5.4.1683. Пакетный Конфигуратор
и агент по очереди работали с одной файловой копией DemoTrd, без загрузки и применения
конфигурации между запусками. `<W>` — каталог замера с ASCII-путём. Агент слушал только
`127.0.0.1` на отдельном свободном порту. SSH-клиент Paramiko сверял одноразовый ED25519-ключ
и открывал shell без PTY. Пользователь ИБ — `Администратор`, пароль пустой.

```text
1cv8.exe DESIGNER /DisableStartupDialogs /DisableStartupMessages /IBConnectionString File=<W>\ib /N Администратор /Out <W>\designer-cf.log -NoTruncate /DumpCfg <W>\designer.cf
1cv8.exe DESIGNER /DisableStartupDialogs /DisableStartupMessages /IBConnectionString File=<W>\ib /N Администратор /Out <W>\designer-files.log -NoTruncate /DumpConfigToFiles <W>\bdump
1cv8.exe DESIGNER /IBConnectionString File=<W>\ib /Out <W>\agent.log /AgentMode /AgentListenAddress 127.0.0.1 /AgentPort <свободный> /AgentSSHHostKey <W>\host-ed25519 /AgentBaseDir <W>\agent
  options set --show-prompt=no --output-format=json
  common connect-ib
  config dump-config-to-files --dir=adump
  config dump-cfg --file=a.cf
```

Команды агента выполнялись в отдельных SSH-сессиях с теми же настройками. Файлы
агента записаны под `<W>\agent\0`. Обе пакетные команды завершились с кодом 0, обе
команды выгрузки агента вернули `success`.

- `.cf` — 922 720 016 байт каждый, прямое побайтовое сравнение без расхождений.
  SHA-256 обоих пакетов — `e0134bd54588c2e8678a03377f3d6b5461b3c8f08302e00147f9ebd7e9ba3c03`.
- Деревья `adump` и `bdump` — по 51 537 файлов, списки относительных путей равны.
  Сравнение SHA-256 содержимого обнаружило девять расхождений. `ConfigDumpInfo.xml` совпал.

В следующих файлах различаются только значения элементов цвета диаграммы. Агент во всех
этих элементах записал `auto`. Обозначения значений Конфигуратора в таблице:

- **Белый** — `chColor` = `#FFFFFF`.
- **Текст** — `labelsColor`, `ttlTxtColor`, `legTxtColor`, `chTxtColor` = `style:FormTextColor`.
- **Фон** — `bkgColor`, `ttlColor`, `legColor` = `style:FormBackColor`.

| Файл | Что записал Конфигуратор |
| --- | --- |
| `Catalogs/ВариантыАнализаЦелевыхПоказателей/Forms/НастройкаДемоДанных/Ext/Form.xml` | Белый (1 набор) |
| `DataProcessors/ПроверкаКонтрагента/Forms/Форма/Ext/Form.xml` | Текст (3 набора) |
| `DataProcessors/ПроверкаКонтрагента/Templates/ФинансовыйАнализ/Ext/Template.xml` | Белый, текст, фон (6 наборов) |
| `InformationRegisters/СезонныеКоэффициенты/Forms/СезонныеКоэффициенты/Ext/Form.xml` | Белый (1 набор) |
| `Reports/АнализЖурналаРегистрации/Templates/ПродолжительностьРаботыРегламентныхЗаданий/Ext/Template.xml` | Белый, текст, фон (1 набор) |
| `Reports/ДлительностьОтложенногоОбновления/Templates/ДиаграммаГанта/Ext/Template.xml` | Белый, текст, фон (1 набор) |
| `Reports/ДосьеКонтрагента/Templates/ФинансовыйАнализ/Ext/Template.xml` | Белый, текст, фон (6 наборов) |
| `Reports/СверкаРасчетовСКонтрагентами/Forms/ФормаОтчета/Ext/Form.xml` | Текст (1 набор) |
| `Reports/СравнительныйАнализПоказателейРаботыМенеджеров/Templates/СравнительныйАнализМенеджеров/Ext/Template.xml` | Белый, текст, фон (1 набор) |

**Вывод SSH вне массивов.** До настройки JSON пришли баннер и `designer> `. После настройки
сохраняли исходные байты обычного и расширенного потоков SSH, разбирая последовательные
массивы целиком. Расширенный поток во всех пробах ниже пуст.

| Проба | Что получил клиент |
| --- | --- |
| `config dump-cfg` без `--file` | Один массив со справкой и `error` / `CommandFormatError`. |
| `config dump-config-to-files --dir=adump` | До первых байтов прошло 15,6 с. Два смежных массива, 12 сообщений `log` с предупреждением об именах длиннее 80 символов и отдельный `success`. |
| `config dump-cfg --file=a.cf` | Первые байты на 63,9 с, один массив с `success`. |
| `config dump-config-to-files --dir=eofdump`, клиент отправил SSH EOF на 0,25 с и продолжил читать | Первые байты на 8,2 с. К 117,3 с агент отправил те же два массива (2 903 байта, равны контрольному выводу), затем SSH EOF и закрытие канала. Следующий shell открылся. |
| `common disconnect-ib`, затем `common shutdown` | Один массив с `success` на отключение от ИБ. На `shutdown` канал получил SSH EOF и закрылся без данных за 3,2 с, процесс агента завершился с кодом 0. |

Текста вне массивов после включения JSON в этих сценариях не обнаружено. При полном
обрыве транспорта клиент видит только данные до закрытия соединения. Изменение реакции
раннера на текстовый ответ вынесено в [#544](https://github.com/IngvarConsulting/v8-runner-rust/issues/544).

## Управляемый агент: одноразовый ключ раннера и свободный порт

Замер 08.10.2026. Задача: [#429](https://github.com/IngvarConsulting/v8-runner-rust/issues/429). Платформы
8.3.27.2074 и 8.5.4.1878, macOS 27.0 (arm64). Linux и Windows — не мерено: стенда нет; права
файла ключа на Windows (п. 4) тоже не мерены.

**Ключ и порт раннера.** Раннер, собранный из `master` (`f703574d`), выгружал базу с фикстурой
(`providers.dump: agent`, секции `tools.designer_agent` нет, `v8-runner --json-message dump
--force`). Он поднял агента так:

```text
1cv8 DESIGNER /IBConnectionString File=<ib> /AgentMode /AgentPort 51785 /AgentListenAddress 127.0.0.1 /AgentSSHHostKey <work>/agent/host-keys/host-key-<pid>-<uuid> /AgentBaseDir <work>/agent/base
```

| | 8.3.27.2074 | 8.5.4.1878 |
| --- | --- | --- |
| файл ключа | `0600`, `-----BEGIN OPENSSH PRIVATE KEY-----`, открытая часть `ssh-ed25519 … v8-runner managed agent` | то же |
| `ssh-keyscan -t ed25519 -p <порт> 127.0.0.1` | тот же открытый ключ; `SHA256:U+qOj2KS4u0OKTX1rjTPuvswoA4Tt541L9Em8QFX5Xw` и у `ssh-keygen -lf <файл>`, и у опубликованного | то же, `SHA256:Sg0tC/BHVX1iOkNnUJo18d5vZPJP6WURRqSwETFULjU` |
| порт | 51785 — из привязки к `127.0.0.1:0` | 52551 |
| исход | сессия закреплена на ключе, `ok: true`, 51 файл, 9 с; файл ключа удалён, процесса агента нет | то же, 11 с |

Баннер SSH на 8.3.27.2074 — `SSH-2.0-libssh_0.9.3`. Все порты замера (51477–62048) выбраны
привязкой к порту 0, то есть из эфемерного диапазона macOS 49152–65535, и приняты обеими
платформами. Ключ `ssh-keygen -t ed25519 -C "v8-runner managed agent"` с правами `0600`
агент 8.3.27 тоже принимает и публикует.

**Занятый `/AgentPort`.** Агент запускался той же командной строкой с `/Out <файл>` и без него
на порт, который уже держали:

| кто держит порт | 8.3.27.2074 | 8.5.4.1878 |
| --- | --- | --- |
| слушатель на `127.0.0.1:<порт>`, не SSH | выход **rc=0** через 2,6 с | **rc=0** через 22,3 с |
| слушатель на `0.0.0.0:<порт>` | rc=0, 2,7–3,1 с | rc=0, 22,4 с |
| другой агент 8.3/8.5 на своей копии базы | rc=0, 2,6 с; первый агент продолжает отвечать | rc=0, 22,3 с; то же |

stdout и stderr процесса пусты. Текст есть только в файле `/Out`: «Фатальная ошибка
SSH-сервера: Binding to 127.0.0.1:<порт>: Address already in use». До выхода агент держится
столько же, сколько обычно поднимается до слушателя: 8.3.27 — около 2 с, 8.5.4 — около 21 с.
Попутно: файла ключа нет — тоже rc=0 (2,6 с на 8.3.27, 11 с на 8.5.4), в `/Out` «Фатальная
ошибка SSH-сервера: Ошибка установки ключа хоста».

**Что видит раннер сейчас** (тот же `f703574d`, 8.3.27, объявленный `port`,
`startup_timeout_ms: 60000`):

| кто держит порт | ответ раннера |
| --- | --- |
| слушатель, не SSH | через **61 с** `environment_unavailable`: «managed agent did not accept a session within 60000 ms; last: agent at 127.0.0.1:<порт> is unreachable: Connection reset by peer (os error 54)», хотя агент вышел через 2,6 с |
| другой агент | через 0,37 с `environment_unavailable`: «… answered with host key SHA256:…, not with the key the runner handed to the agent it launched (SHA256:…): another SSH server holds the port …» |

**Вывод для потребителей.**

- Ключ раннера (OpenSSH, ED25519, комментарий `v8-runner managed agent`, `0600`) и
  свободный эфемерный порт обе платформы принимают; опубликованный отпечаток равен отпечатку
  файла.
- Отличимого кода выхода у занятого порта нет: rc=0, как у любого выхода агента. Отсутствие
  слушателя к сроку тоже не годится: порт слушает чужой процесс. Структурный сигнал один —
  **процесс агента завершился раньше первой аутентифицированной сессии**. Причину («порт
  занят», «нет ключа») называет только проза `/Out`, а раннер `/Out` агенту не передаёт.
- Раннер этот выход сейчас не замечает и ждёт весь `startup_timeout_ms` (по умолчанию
  120 с).
- Без лицензии (8.5.4.1878, тот же день) агент поднимается и слушает порт, но отвергает
  вход по SSH с пустой парой. Раннер отвечает «agent at … rejected the credentials of user
  ''», а пакетный Конфигуратор — «Не найдена лицензия…».

## Разрыв сессии с агентом во время долгой команды

Замер 08.10.2026. Задача: [#296](https://github.com/IngvarConsulting/v8-runner-rust/issues/296), п. 1;
методика — раздел «Отмена у чужого агента и шлюза SSH». Платформа 8.3.27.2074, macOS 27.0
(arm64). Путь `attached`: агента поднимал не раннер, а замер.

**Стенд.** Файловая база с фикстурой и 10 000 общими модулями по 63 КБ текста; выгрузка —
20 051 файл. Пакетный `/DumpConfigToFiles` — 95 с, агент — 81 с. Клиент SSH — свой на
`russh` 0.63, как у раннера: без псевдотерминала, пустая пара. Сессия: `options set
--show-prompt=no --output-format=json`, `common connect-ib`, затем `config
dump-config-to-files --dir=dump`. Разрыв — через 3 с после появления первых файлов. Каждую
секунду записывались число файлов, процессорное время `1cv8`, а раз в 11–13 с — новая
сессия с `common connect-ib`.

```text
1cv8 DESIGNER /IBConnectionString File=<W>/ibbig /AgentMode /AgentPort <свободный> /AgentListenAddress 127.0.0.1 /AgentSSHHostKey <W>/key /AgentBaseDir <W>/base
```

| вариант | после разрыва | новая сессия | итог |
| --- | --- | --- | --- |
| В, контроль: сессию не трогать | ответ `success` на 81,0 с | — | 20 051 файл |
| А: `common disconnect-ib`, сразу EOF, закрытие канала и `disconnect` соединения (на 4,1 с) | файлы растут до 20 051, процессорное время 6 → 86 с | до 76,8 с отказ запроса shell (`channel request` → failure); на 90,2 с shell есть, `connect-ib` — `success` | 20 051 файл, `diff -rq` с контролем пуст |
| Б: клиент убит, соединение закрыто без `disconnect-ib` (на 4,05 с) | так же | до 76,2 с отказ shell, на 90,0 с `success` | так же |
| А2: `common disconnect-ib` без закрытия сессии | ответ на выгрузку на 89,8 с, ответ `success` на `disconnect-ib` — на 91,6 с | — | так же |

**Как читать.** Разрыв сессии команду не снимает: выгрузка идёт до конца, а её результат
полон и побайтно равен контрольному и пакетному. `disconnect-ib` shell исполняет только после
текущей команды. Пока команда идёт, агент не даёт новой сессии даже shell: соединение и
вход проходят, а запрос shell отвергается. Следующая сессия раннера к этому агенту до конца
команды получит отказ на запросе shell, а не ответ «база занята».

`infobase-tools dump-ib` на этой базе выполняется меньше секунды (`.dt` 3,8 МБ, конфигурация
внутри сжата), долгой команды из неё не вышло — не мерено. Шлюз автономного сервера
(`gate`) и 8.5.4.1878 не мерены: шлюз в этот замер не входил, а 8.5.4 в тот же день не
нашла лицензии.

### Шлюз автономного сервера раннера: отмена и второй сигнал

Замер 11.11.2026. Задача: [#296](https://github.com/IngvarConsulting/v8-runner-rust/issues/296).
Windows 11, 8.5.1.1529, `standalone start` раннера над копией файловой базы БСП 3.2.1;
`providers.pull: agent`, `pull main --force` через шлюз SSH, сборка ветки #296. Выгрузка
агента — 15–30 с, 9 678 файлов. `Ctrl+C` — `GenerateConsoleCtrlEvent` в собственной консоли
раннера: первый через 4 с после запуска, второй — через 2 с после строки ожидания в журнале.

| прогон | исход |
| --- | --- |
| один `Ctrl+C` | журнал: ожидание итога; транскрипт: итог `success` прочитан; ответ `cancelled`, выход 4; набор не тронут |
| два `Ctrl+C` | второй через 2,1 с после первого; выход через 0,5 с после второго; `agent_command_abandoned` рода `platform`, выход 4; набор не тронут |
| после брошенной | каталог выгрузки на стороне шлюза рос и после выхода раннера, до 9 678 файлов; следующая команда — отказ агента «Ошибка блокировки информационной базы для конфигурирования… уже работает конфигуратор» и через 80 с; `standalone restart` снимает блокировку |

**Как читать.** Разрыв сессии команду шлюза тоже не снимает, как и у `attached`: агент
доводит выгрузку до конца. `common disconnect-ib`, отправленный в сессию брошенной команды,
до агента не доходит: сеанс Конфигуратора держит базу и после конца выгрузки, пока сервер не
перезапущен. Пока раннер убирал каталог обмена брошенной команды по SFTP, удаление шло
наперегонки с агентом 18 с и кончалось отказом «каталог не пуст» — после второго сигнала
каталог больше не убирается. Однажды после брошенной команды новая сессия шлюза повисла на
открытии, и `Ctrl+C` её не снял; помог `standalone restart` (не воспроизвелось). Сбор полной
выгрузки по SFTP на этой базе отказывает на длинном пути формы
(`…/Forms/ОткрытиеВнешнейОбработкиИлиОтчетаСВыборомБезопасногоРежима/Ext/Form/Module.bsl`,
`sftp status 2`) и без прерывания — к #296 это не относится.

**Повтор на итоговой сборке #627 (`7d9d5bf3`), 11.11.2026**, та же база и тот же сервер:

| прогон | время | исход |
| --- | --- | --- |
| один `Ctrl+C` | сигнал на 4 с, выход на 24,6 с, итог агента прочитан | `cancelled`, выход 4; исходники не тронуты |
| два `Ctrl+C` | сигналы на 4,0 и 6,3 с, выход на 6,5 с | `agent_command_abandoned`, выход 4; исходники не тронуты |
| один `CTRL_BREAK` (`GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid)`) раннеру, запущенному в своей группе процессов (`CREATE_NEW_PROCESS_GROUP`) | сигнал на 4 с, выход на 24,3 с, итог агента прочитан | `cancelled`, выход 4; исходники не тронуты |

До #627 раннер `CTRL_BREAK` не слушал, и процесс завершался без ответа. Так отменяет раннер
Unica: Ctrl+C в чужую группу процессов Windows не доставляет.

**Попытка из PR #542, 06.11.2026.** Подготовка к живому замеру шлюза: изолированная копия
DemoTrd, локальный Конфигуратор 8.3.27.2074 получил идентификатор поколения. Через `ibsrv`
той же версии на loopback с закреплённым ключом команда
`v8-runner --workdir <проект> --config <проект>/v8project.yaml --json-message extensions list`
на master и на выпуске 0.16.0 вернула 2 `environment_unavailable`: шлюз отверг
SSH-аутентификацию. Пробы SSH на 8.3.27.2342 и 8.5.1.1529 тоже остановились на
аутентификации, до выгрузки через шлюз дело не дошло. 11.11.2026 на автономном сервере,
поднятом раннером (`standalone start`), вход прошёл (таблицы выше). Причина отказа 06.11 не
установлена: вход проверяли на сервере, поднятом вручную.

## Поколение после применения и после загрузки без применения

Замер 08.10.2026. Задача: [#210](https://github.com/IngvarConsulting/v8-runner-rust/issues/210)
(`apply`, `push --no-apply`). Платформа 8.3.27.2074, macOS; файловая база, каждое состояние —
на своей копии каталога базы. Фикстуры `tests/fixtures/designer/configuration` и
`tests/fixtures/designer/extension` (`Расширение1`); изменение основной — строка комментария в
конце `CommonModules/ОбщийМодуль1/Ext/Module.bsl`, расширения — `<Comment>` параметра сеанса
`Расш1_ПараметрСеанса1`. В каждой точке токен читали оба инструмента: Конфигуратор (Д) и `ibcmd` (И).

```text
ibcmd infobase --data <W>/ib_data --db-path <W>/ib create
1cv8 DESIGNER /DisableStartupDialogs /DisableStartupMessages /F <W>/ib /Out <f> -NoTruncate /GetConfigGenerationID [-Extension Расширение1]
ibcmd infobase --data <W>/ib_data --db-path <W>/ib config generation-id [--extension=Расширение1]
1cv8 DESIGNER … /LoadConfigFromFiles <W>/src1 [-files CommonModules/ОбщийМодуль1/Ext/Module.bsl]
1cv8 DESIGNER … /LoadConfigFromFiles <W>/ext1 -Extension Расширение1
1cv8 DESIGNER … /UpdateDBCfg [-Extension Расширение1]
1cv8 DESIGNER … /LoadConfigFromFiles <W>/src1 /UpdateDBCfg                    # одним запуском
1cv8 DESIGNER … /LoadConfigFromFiles <W>/ext1 -Extension Расширение1 /UpdateDBCfg
ibcmd infobase … config import [--extension=Расширение1] <W>/src1
ibcmd infobase … config apply [--extension=Расширение1] --force --dynamic=auto
ibcmd infobase … config reset
```

Все вызовы ниже — rc=0; чтение — около 2,3 с у Конфигуратора и 4,5 с у `ibcmd`, загрузка и
применение — 2,5–5,5 с. Токены сокращены до первых восьми знаков; у основной конфигурации все
они имеют вид «32 hex и `00000000`», у расширения — 40 hex без нулевого хвоста.

**Основная конфигурация.** Д и И отдают одно и то же значение во всех состояниях.

| состояние | Д = И |
| --- | --- |
| пустая база | сорок нулей |
| `/LoadConfigFromFiles` без применения | `459b5862` |
| затем `/UpdateDBCfg` (база S1) | `459b5862` — **не изменился** |
| S1 + полная загрузка изменённого модуля без применения | `b86e3d32` |
| то же, загрузка тех же файлов ещё раз | `dfba80e8` — снова новый |
| S1 + частичная загрузка (`-files`) без применения | `94c95888` |
| S1 + `ibcmd config import` без применения | `17d6d9a3` |
| загрузка, затем `/UpdateDBCfg` | прежний токен загрузки (`b86e3d32`, `94c95888`, `17d6d9a3`) |
| загрузка, затем `ibcmd config apply --force --dynamic=auto` | прежний токен загрузки (`b86e3d32`, `17d6d9a3`) |
| S1 + `/LoadConfigFromFiles … /UpdateDBCfg` одним запуском | `a0e1ae6e` — новый, того же вида |
| S1 + загрузка того же дерева, что уже применено, затем `/UpdateDBCfg` | `b2d4f37e` после загрузки, после применения тот же |
| загрузка без применения, затем `ibcmd config reset` | `459b5862` — значение S1 вернулось |
| повторное применение без изменений (`/UpdateDBCfg` или `config apply`, на S1 и после применения) | без изменений |

Пустое `/UpdateDBCfg` пишет пустой `/Out` с rc=0, пустое `config apply` — обычные строки
`[INFO] …`. Загрузки и применения основной конфигурации токены расширения не меняют.

**Расширение** `Расширение1`. Здесь **Д и И читают разное**.

| состояние | Д | И |
| --- | --- | --- |
| загружено в первый раз, не применено | сорок нулей | `c4cac2b6` |
| применено (S1) | `c4cac2b6` | `c4cac2b6` |
| S1 + `/LoadConfigFromFiles -Extension` или `config import --extension`, без применения | `c4cac2b6` | `3920612b` |
| то же, загружено дважды | `c4cac2b6` | `3920612b` |
| затем загружено прежнее дерево `ext0`, без применения | `c4cac2b6` | `c4cac2b6` |
| загрузка, затем `/UpdateDBCfg -Extension` или `config apply --extension` | `3920612b` | `3920612b` |
| S1 + `/LoadConfigFromFiles ext1 -Extension Расширение1 /UpdateDBCfg` одним запуском | `3920612b` | `3920612b` |
| повторное применение без изменений (обоими инструментами) | без изменений | без изменений |

`-Extension` дважды в одном запуске (`/LoadConfigFromFiles … -Extension Р /UpdateDBCfg -Extension Р`) —
rc=1, `/Out` «Ошибка в параметрах командной строки.». `/UpdateDBCfg -Extension Р /LoadConfigFromFiles
<ext1>` — rc=1, «Загрузка не должна менять принадлежность основного объекта конфигурации»: ключ
относится к одной команде запуска, а не к обеим. Токены расширения у обоих отказов не изменились.

**8.5.4.1878 не замерена.** Конфигуратор на каждый вызов отвечал rc=1 за ~22 с, `/Out`:
«Не найдена лицензия. Не обнаружен ключ защиты программы или полученная программная лицензия!».
`ibcmd` не завершался: `infobase create` и первые `config generation-id` печатали результат
(`… успешно завершено`, `2af84151e959af78eab1cb38d137eedf33543af5`) и не выходили 300 с, позже —
ни строки за 60 с; повторы раз в ~2,5 мин с 13:05 до 13:42 дали то же. `sample` показывал главный поток в `uv_run` из
`InfoBaseManagementOfflineSession::run`. В то же время так же висел `ibcmd` 8.5 другого замера.
Процессы сняты по тайм-ауту. Вопрос о 8.5 остаётся открытым до рабочей лицензии и `ibcmd` 8.5 на стенде.

**Вывод для потребителей.** У основной конфигурации токен — поколение **основной** конфигурации:
он новый после каждой записи, даже того же содержимого, а применение (`/UpdateDBCfg`, `config apply --dynamic=auto`,
в отдельном запуске или в одном с загрузкой) его не меняет; `config reset`
возвращает токен конфигурации базы данных. Поэтому `apply` (#210) по токену не отличить ни от
пустого действия, ни от «ничего не делали»: «применено ли» отвечает признак непринятого
(раздел «Признаки „есть непринятое“…»), а не поколение. Отсюда вывод (раннер не запускался,
мерены команды платформы): `push --no-apply` меняет токен так же, как `push` с применением. Пустое применение токен не меняет. У расширения токен — по содержимому
(то же дерево — то же значение, возврат дерева — прежнее значение), и инструменты читают разные
стороны: `ibcmd --extension` — загруженное расширение, `/GetConfigGenerationID -Extension` —
применённое (до первого применения — сорок нулей). Совпадают они только у применённого
расширения; это и есть расхождение токенов расширения из раздела «Идентификатор поколения».
Сравнивать токены расширения можно лишь от одного инструмента, а у Конфигуратора загрузка
без применения токен расширения не меняет.

## Поколение до загрузки, после загрузки без применения и после применения: кто грузит, кто читает (#653)

Замер 12.11.2026. Задача: [#653](https://github.com/IngvarConsulting/v8-runner-rust/issues/653).
Windows 11, файловые базы во временном каталоге, не на стенде. Фикстуры:
`tests/fixtures/designer/configuration` и `tests/fixtures/designer/extension` (`Расширение1`). У 8.3.24
это их копия с форматом 2.17, режимами совместимости `Version8_3_24` и без функциональности
мобильного приложения `TextToSpeech`. Изменения те же, что в разделе «Поколение после применения
и после загрузки без применения»: строка комментария в конце модуля `ОбщийМодуль1`, у
расширения — `<Comment>` параметра сеанса `Расш1_ПараметрСеанса1`.

На каждый случай «кто грузит» — своя свежая база:

- **основная конфигурация:** база создаётся с исходной конфигурацией (`ibcmd infobase create --import --apply`);
- **расширение:** то же, а затем исходное расширение загружается и применяется пакетным Конфигуратором.

Точки:

1. до загрузки;
2. после загрузки изменения **без применения** этим загрузчиком;
3. после применения **тем же** загрузчиком.

В каждой точке поколение читают все трое, теми командами, что раннер: `ibcmd` (И), пакетный
Конфигуратор (Д) и агент (А). Агент — отдельный процесс `/AgentMode` на каждый шаг; сессия SSH
без терминала, `common connect-ib`, команда, `common disconnect-ib`. Все загрузки и применения
вернули rc=0 и `success`.

```text
# создание и подготовка
ibcmd infobase --data=<d> --db-path=<ib> create --import=<configuration> --apply --force
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /DisableStartupMessages /Out <f> -NoTruncate /LoadConfigFromFiles <ext0> -Extension Расширение1
1cv8 DESIGNER … /UpdateDBCfg -Extension Расширение1 -Dynamic-
# загрузка без применения (с расширением — ключ расширения)
ibcmd infobase … config import [--extension=Расширение1] <src1>
1cv8 DESIGNER … /LoadConfigFromFiles <src1> [-Extension Расширение1]
агент: config load-config-from-files --dir=src1 --update-config-dump-info [--extension=Расширение1]
# применение тем же загрузчиком
ibcmd infobase … config apply [--extension=Расширение1] --force --dynamic=disable
1cv8 DESIGNER … /UpdateDBCfg [-Extension Расширение1] -Dynamic-
агент: config update-db-cfg [--extension=Расширение1] --dynamic-disable
# чтение
ibcmd infobase … config generation-id [--extension=Расширение1]       # И
1cv8 DESIGNER … /GetConfigGenerationID [-Extension Расширение1]        # Д
агент: config generation-id [--extension=Расширение1]                  # А
```

Ниже значения токенов — первые восемь знаков; в каждой ячейке — И / Д / А.

**Основная конфигурация.**

| платформа | грузит | 1 до загрузки | 2 загружено, не применено | 3 применено |
| --- | --- | --- | --- | --- |
| 8.3.27.2342 | `ibcmd` | `27f3c3de` / `27f3c3de` / `27f3c3de` | `d287878d` / `d287878d` / `d287878d` | `d287878d` / `d287878d` / `d287878d` |
| 8.3.27.2342 | Конфигуратор | `55d41a2e` / `55d41a2e` / `55d41a2e` | `d9dad57e` / `d9dad57e` / `d9dad57e` | `d9dad57e` / `d9dad57e` / `d9dad57e` |
| 8.3.27.2342 | агент | `6874a61c` / `6874a61c` / `6874a61c` | `39b15930` / `39b15930` / `39b15930` | `39b15930` / `39b15930` / `39b15930` |
| 8.5.1.1529 | `ibcmd` | `cd8090c5` / `cd8090c5` / `cd8090c5` | `18f5189d` / `18f5189d` / `18f5189d` | `18f5189d` / `18f5189d` / `18f5189d` |
| 8.5.1.1529 | Конфигуратор | `ab8b74b4` / `ab8b74b4` / `ab8b74b4` | `00ff97f1` / `00ff97f1` / `00ff97f1` | `00ff97f1` / `00ff97f1` / `00ff97f1` |
| 8.5.1.1529 | агент | `6c40fc1c` / `6c40fc1c` / `6c40fc1c` | `1abb2ea5` / `1abb2ea5` / `1abb2ea5` | `1abb2ea5` / `1abb2ea5` / `1abb2ea5` |
| 8.3.24.1819 | `ibcmd` | `eeb06f58` / `eeb06f58` / `eeb06f58` | `210b4c9d` / `210b4c9d` / `210b4c9d` | `210b4c9d` / `210b4c9d` / `210b4c9d` |
| 8.3.24.1819 | Конфигуратор | `cdb53d24` / `cdb53d24` / `cdb53d24` | `b022ffcc` / `b022ffcc` / `b022ffcc` | `b022ffcc` / `b022ffcc` / `b022ffcc` |
| 8.3.24.1819 | агент | `4d8f0932` / `4d8f0932` / `4d8f0932` | `cea97ded` / `cea97ded` / `cea97ded` | `cea97ded` / `cea97ded` / `cea97ded` |

**Расширение.**

| платформа | грузит | 1 до загрузки | 2 загружено, не применено | 3 применено |
| --- | --- | --- | --- | --- |
| 8.3.27.2342 | `ibcmd` | `2ce35e47` / `2ce35e47` / `2ce35e47` | `b2b7791b` / `2ce35e47` / `2ce35e47` | `b2b7791b` / `b2b7791b` / `b2b7791b` |
| 8.3.27.2342 | Конфигуратор | `a0122f87` / `a0122f87` / `a0122f87` | `ae100747` / `a0122f87` / `a0122f87` | `ae100747` / `ae100747` / `ae100747` |
| 8.3.27.2342 | агент | `9780770c` / `9780770c` / `9780770c` | `06e8d5e1` / `9780770c` / `9780770c` | `06e8d5e1` / `06e8d5e1` / `06e8d5e1` |
| 8.5.1.1529 | `ibcmd` | `ea8baf64` / `ea8baf64` / `ea8baf64` | `c14d23ab` / `ea8baf64` / `ea8baf64` | `c14d23ab` / `c14d23ab` / `c14d23ab` |
| 8.5.1.1529 | Конфигуратор | `9553db6a` / `9553db6a` / `9553db6a` | `d8007a11` / `9553db6a` / `9553db6a` | `d8007a11` / `d8007a11` / `d8007a11` |
| 8.5.1.1529 | агент | `7e2d8d45` / `7e2d8d45` / `7e2d8d45` | `340e6cd9` / `7e2d8d45` / `7e2d8d45` | `340e6cd9` / `340e6cd9` / `340e6cd9` |
| 8.3.24.1819 | `ibcmd` | `bbd8592f` / `bbd8592f` / `bbd8592f` | `412ef76d` / `bbd8592f` / `bbd8592f` | `412ef76d` / `412ef76d` / `412ef76d` |
| 8.3.24.1819 | Конфигуратор | `bbd8592f` / `bbd8592f` / `bbd8592f` | `d05e4e10` / `bbd8592f` / `bbd8592f` | `d05e4e10` / `d05e4e10` / `d05e4e10` |
| 8.3.24.1819 | агент | `bbd8592f` / `bbd8592f` / `bbd8592f` | `d05e4e10` / `bbd8592f` / `bbd8592f` | `d05e4e10` / `d05e4e10` / `d05e4e10` |

Чтение в сессии агента занимает 0,01–0,02 с, процессом `ibcmd` — 1,6–2,1 с, пакетным
Конфигуратором — 1,0–1,2 с.

**Выводы.**

- **Основная конфигурация.** Все три читателя отдают одно значение во всех точках, и это
  поколение **загруженной** конфигурации. Оно новое после загрузки без применения, а применение
  его не меняет. От того, кто грузил и применял, ответ не зависит. Это совпадает с разделом
  «Поколение после применения и после загрузки без применения» и добавляет к нему агента.
- **Расширение.** `ibcmd` отдаёт поколение **загруженного** расширения, а Конфигуратор и агент —
  **применённого**. В точке 2 у них разные значения при любом загрузчике, в том числе когда
  расширение без применения загрузил сам агент. В точках 1 и 3 все трое совпадают. Расхождение
  дают не загрузка и не применение каким-то одним инструментом, а сама величина, которую отдаёт
  читатель.
- **На 8.3.24** одно и то же дерево расширения дало одинаковый токен в трёх разных базах
  (`bbd8592f`), а изменённое — одинаковый у Конфигуратора и агента (`d05e4e10`), но другой у
  `ibcmd` (`412ef76d`). На 8.3.27 и 8.5.1 токен одного и того же дерева в разных базах разный.
  Почему так, этот замер не выяснял.

## `ibcmd infobase dump|restore` файловой базы и признак сеанса

Замер 08.10.2026. Задача: [#435](https://github.com/IngvarConsulting/v8-runner-rust/issues/435)
(для [#226](https://github.com/IngvarConsulting/v8-runner-rust/issues/226), правило
`INV.USE-CASES.IBCMD-TAKES-A-DT-ONLY-WITH-EXCLUSIVE-ACCESS`). Платформа 8.3.27.2074 (повтор —
8.5.4.1878, ниже), macOS (Darwin 27.0.0). База — файловая, из фикстуры
`tests/fixtures/designer/configuration` (`ibcmd infobase create --import=<xml> --apply --force`).
Вызов — в форме адаптера раннера: `ibcmd infobase --data=<d> --db-path=<ib> dump|restore <file.dt>`.
Windows (режим разделения при `CreateFile`) и Linux (`/proc/locks`, `lslocks`) не мерены.

**Справка.** У `dump` ключи только `--user`, `--password` и путь; про сеансы ничего. У `restore` —
`--user`, `--password`, `--create-database`, `--force` («Принудительное завершение сеансов
информационной базы перед загрузкой»), `--session-terminate-message`. Режимы `session`
(`info|list|terminate|interrupt-current-server-call`) и `lock list` из общих параметров знают
только `--pid` и `--remote`. Общий ключ `--lock=<path>` — «Путь к файлу блокировки каталога
данных автономного сервера» (по умолчанию `lock.pid` в `--data`), к базе отношения не имеет.

**Без сеансов.**

| вызов | rc | исход |
| --- | --- | --- |
| `dump` в новый файл | 0 | ~4,7 с; `[INFO] Выгрузка информационной базы в файл...` / `…успешно завершена`, stderr пуст; 69 750 байт |
| `dump` поверх существующего `.dt` | 0 | перезаписан без вопроса; байты равны первому снимку — снимок детерминирован |
| каталога цели нет | 255 | `Файл не обнаружен '<path>'. 2(0x00000002): No such file or directory…`; каталог не создаётся |
| базы нет | 255 | «Отсутствует файл базы данных '<ib>/1Cv8.1CD'»; **файл цели создан пустым** |
| `restore --create-database` снимка в новую базу | 0 | `config save --db` копии побайтно равен исходной базе |

**С открытым сеансом.** Сеанс открыт за 25 с до проверок. «База не изменена» — `config save --db`
после вызова равен исходному (загружался снимок пустой базы, отличимый по `config save --db`).

| кто держит базу | `dump` | `restore` | `restore --force --session-terminate-message=…` |
| --- | --- | --- | --- |
| тонкий клиент `1cv8c ENTERPRISE /F <ib>` | 255, ~6–8 с, «Ошибка исключительной блокировки информационной базы.» | 255, то же; база не изменена | 255, то же; сеанс жив, база не изменена |
| Конфигуратор `1cv8 DESIGNER /F <ib>` | 255, ~2 с, «Ошибка блокировки информационной базы для конфигурирования.» / «Возможно, информационная база уже открыта Конфигуратором.» | 255, то же | 255, то же; Конфигуратор жив |
| агент `1cv8 DESIGNER /F <ib> /AgentMode …` до `common connect-ib` и после `common disconnect-ib` | 0 | 0, база загружена | 0 |
| тот же агент после `common connect-ib` | 255, как у Конфигуратора | не мерено | не мерено |
| `ibsrv --db-path=<ib>` без клиентов | 255, «…исключительной блокировки…» | 255 | 255; `ibsrv` жив |

**Отказ `dump` портит цель.** При любом отказе — сеанс, нет базы, неверный пароль, чужая
блокировка — `dump` уже создал файл цели или **обрезал существующий `.dt` до 0 байт**.
**`restore --force` сеансов файловой базы не завершает** — ни клиента, ни Конфигуратора, ни
`ibsrv`.

**Признак сеанса.**

- `ibcmd` его не даёт. `ibcmd session list --data=<d> --db-path=<ib>` и `… --db-path=<ib>` —
  rc=2, «Ошибка разбора параметра: --data=…»; `ibcmd lock list --data … --db-path …` — rc=2;
  `ibcmd infobase --data … --db-path … session list` — rc=2, «Указана неполная команда».
  `ibcmd session list --pid=<ibsrv>` при `ibsrv` без клиентов — rc=0 и пустой ответ, хотя база
  занята.
- Код выхода отказ не отличает: «исключительная блокировка», «для конфигурирования», «нет
  базы», «файл не обнаружен», неверный пароль — все rc=255; rc=2 — только ошибка разбора.
- **Признак есть в ядре: advisory-блокировка `fcntl` на `1Cv8.1CD`.** На macOS нет
  `/proc/locks` и `lslocks`; смотрели `F_GETLK` по каждому файлу каталога базы и `lsof`.
  Каждый процесс, открывший базу, — тонкий клиент, Конфигуратор, агент после `connect-ib`,
  `ibsrv`, сам `ibcmd` — держит `F_RDLCK` на одном байте со смещением `0x7FFFFFFFFFFFFFFE`
  файла `1Cv8.1CD` (так же на `1Cv8.1CL`, у клиентов и на `1Cv8snc.1CD`, `1Cv8tmp.1CD`).
  Исключительная операция держит на том же байте `F_WRLCK`. Конфигуратор, агент после
  `connect-ib`, `ibsrv` и `ibcmd` ещё держат `F_WRLCK` на байтах 1–3 и 6–8 файла
  `1Cv8.cgr.cfl` — это и есть «блокировка для конфигурирования». Свой процесс при открытом
  сеансе получает на `1Cv8.1CD` от `F_GETLK` (`F_WRLCK`, весь файл) ответ `F_RDLCK pid=<держатель>`,
  а неблокирующие `F_SETLK F_WRLCK` и `flock(LOCK_EX|LOCK_NB)` — `EAGAIN` (35); без сеанса —
  `F_UNLCK`, обе блокировки берутся. На macOS `flock` и `fcntl` конфликтуют между собой.
- Файлы каталога признаком не служат. С сеансом появляются `1Cv8.1CD.cfl`, `1Cv8.1CL(.cfl)`,
  `1Cv8snc.*`, `1Cv8tmp.*`, `1Cv8Log/`, у Конфигуратора `1Cv8.cgr`; после закрытия часть их
  остаётся.
- **После `kill -9` клиента ложной занятости нет:** блокировки снимает ядро, файлы-спутники
  остаются, `F_GETLK` даёт `F_UNLCK`, `dump` и `restore` — rc=0.

**Держит ли `ibcmd` базу на время снимка.** База с 200 000 элементами справочника (52 МБ,
`.dt` 1,45 МБ), опрос `F_GETLK` на `1Cv8.1CD` каждые 20 мс:

| операция | ход блокировки, `ibcmd` | rc |
| --- | --- | --- |
| `dump` | 0–3,8 с нет; 3,78 `RD`; 4,89 `WR`; 5,18 `RD`; 5,27 нет | 0, 5,3 с |
| `restore` | 3,70 `RD`; 4,81 нет; 4,84–9,81 `WR` | 0, 9,9 с |
| `config save` | 3,78–4,96 `RD`, `WR` нет | 0 |

Исключительно `ibcmd` держит базу только на фазе данных; до неё — разделяемо, как любой
клиент. Окна, где снимок или загрузка идут при чужом сеансе внутри, не нашлось:
тонкий клиент, вошедший до `WR` (старт через 1,5 с после начала `dump`), — `dump` отказал,
rc=255, цель 0 байт, клиент жив. Тонкий клиент, стартовавший при `WR` у `restore`, не вошёл:
«Ошибка разделения доступа к базе данных '<ib>/1Cv8.1CD'», `restore` rc=0. `dump` во время
`ibcmd config save` той же базы (другой `--data`) — оба rc=0: `config save` держит базу
разделяемо.

**Свою блокировку раннер на время `ibcmd` держать не может.** Отдельный процесс держит
блокировку на `1Cv8.1CD`, затем `dump` и тонкий клиент:

| что держит раннер | `ibcmd infobase dump` | тонкий клиент |
| --- | --- | --- |
| `F_WRLCK` на байте `0x7FFFFFFFFFFFFFFE` | 255, «Ошибка разделения доступа к базе данных '<ib>/1Cv8.1CD'», цель 0 байт | не вошёл, тот же текст в `/Out` |
| `F_WRLCK` на весь файл | то же | то же |
| `flock(LOCK_EX)` | то же | то же |
| `F_RDLCK` на том же байте, как клиент | 255, «…исключительной блокировки…» | вошёл |

Блокировка, которая не пускает клиентов, не пускает и `ibcmd`: блокировки `fcntl` принадлежат
процессу, передать их `ibcmd` нельзя.

**База с пользователями.** Пользователь `Админ` с ролью `Администратор` создан внешней
обработкой (`1cv8 ENTERPRISE /F <ib> /Execute <epf> /C user`, `ПользователиИнформационнойБазы`).

| вызов | rc | исход |
| --- | --- | --- |
| `dump` или `restore` без `--user`, stdin `/dev/null` | — | «Для выполнения операции требуется аутентификация в информационной базе», затем `Имя пользователя: ` **без конца**: за 300 с — 390 МБ stdout, процесс снят по таймауту |
| `dump --user=Админ` без `--password` | 255 | приглашение `Пароль для 'Админ': `, затем «Идентификация пользователя не выполнена» |
| неверный `--password` | 255 | то же; цель 0 байт |
| верные `--user` и `--password` | 0 | `dump` и `restore` |

```text
ibcmd infobase --data=<d> --db-path=<ib> create --import=<xml> --apply --force
ibcmd infobase --data=<d> --db-path=<ib> dump <W>/free.dt
ibcmd infobase --data=<d2> --db-path=<ib2> restore --create-database <W>/free.dt
ibcmd infobase --data=<d> --db-path=<ib> restore [--force --session-terminate-message="probe 435"] <W>/empty.dt
ibcmd infobase --data=<d> --db-path=<ib> config save --db <W>/fp.cf
ibcmd session list --data=<d> --db-path=<ib>          # rc=2
ibcmd session list --pid=<ibsrv>                       # rc=0, пусто
1cv8c ENTERPRISE /F <ib> /DisableStartupDialogs /DisableStartupMessages /Out <f>
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /DisableStartupMessages /Out <f>
1cv8 DESIGNER /F <ib> /AgentMode /AgentListenAddress 127.0.0.1 /AgentPort <p> /AgentBaseDir <dir> /AgentSSHHostKeyAuto
ibsrv --data=<srv> --db-path=<ib> --name=m435 --http-port=18414 --direct-regport=18441 --direct-range=18460:18491
python3: fcntl(fd, F_GETLK, {F_WRLCK, start=0, len=0}) по 1Cv8.1CD; lockf/flock LOCK_EX|LOCK_NB
```

**8.5.4.1878.** На этом Mac тонкий клиент 8.5 не открывает базу: в `/Out` пишет «Выдача
клиентских лицензий сервером 1С:Предприятия запрещена». Поэтому сеанс клиента изображал
процесс раннера, державший `F_RDLCK` на том же байте, как клиенты 8.3. Каждый вызов `ibcmd`
8.5 здесь шёл 5–11 минут вместо 5 секунд: `create --import --apply` — 691 с, `dump` — 365 с.
Почти всё это время `ibcmd` держит базу разделяемо: блокировка `RD` с 1,3 с, `WR` 162,50–162,53 с,
снова `RD` до 364 с. Причина задержки не выяснялась.

| случай, копии одной базы | rc | исход |
| --- | --- | --- |
| `dump` без сеансов | 0 | 70 634 байта |
| раннер держит `F_WRLCK` на байте `0x7FFFFFFFFFFFFFFE` | 255 | «Ошибка разделения доступа к базе данных '<ib>/1Cv8.1CD'», цель 0 байт |
| раннер держит `F_RDLCK` там же (как клиент), `dump` | 255 | «Ошибка исключительной блокировки информационной базы.», цель 0 байт |
| то же, `restore --force --session-terminate-message=probe` | 255 | то же |
| `ibsrv --db-path=<ib>` 8.5 без клиентов, `dump` | 255 | то же, цель 0 байт; `ibsrv` держит `RD` на `1Cv8.1CD` и `WR` на байтах 1–3, 6–8 `1Cv8.cgr.cfl`, как 8.3 |

Раскладка блокировок и коды у 8.5 те же, что у 8.3. Конфигуратор, агент и пользователи на
8.5 не мерены.

**Вывод для потребителей.**

- Структурный признак сеанса у файловой базы есть, но не у `ibcmd`. Это блокировка ядра:
  `F_GETLK` (`F_WRLCK`, весь файл) на `1Cv8.1CD` даёт `F_UNLCK`, только если базу никто не
  держит; иначе отвечает типом и pid держателя. Его видят тонкий клиент, Конфигуратор, агент
  после `connect-ib` и `ibsrv`; после `kill -9` ложной занятости нет. Замерено на macOS. На
  Linux механизм `fcntl` тот же, но не замерен. На Windows нужен свой признак.
- Окно между проверкой и запуском закрывает сама платформа. Сеанс, вошедший до
  исключительной фазы, приводит к отказу `ibcmd` (rc=255). Во время этой фазы клиент не
  входит. Отказ отличим только текстом.
- `dump` при любом отказе обрезает цель до 0 байт. Снимать нужно во временный файл рядом и
  переносить его на место только при rc=0.
- `restore --force` у файловой базы бесполезен. Держать базу самим раннером на время работы
  `ibcmd` нельзя: такая блокировка отказывает и `ibcmd`.
- Если в базе есть пользователи, `--user` и `--password` обязательны. Без них `ibcmd`
  не завершается, а бесконечно выводит приглашение: закрытый stdin не помогает.
- Агент раннера держит базу только между `common connect-ib` и `common disconnect-ib`.
  Свой подключённый агент проверка увидит как сеанс.

## IBCMD DT на Linux

07.11.2026, Ubuntu 24.04.4 LTS x86_64, ядро 6.8.0-137-generic, ext4,
платформа 8.5.1.1343. Отдельная копия DemoTrd (`1Cv8.1CD`, 2 019 942 400 байт).
Исходный файл не открывался платформой. Каталоги данных `ibcmd` для прогонов раздельные.

```text
xvfb-run -a <platform>/1cv8c ENTERPRISE /F <W>/ib /N Администратор /DisableStartupDialogs /DisableStartupMessages /Out <W>/out/session.out
ibcmd infobase --data <W>/ibcmd-busy --db-path <W>/ib dump --user Администратор <W>/out/busy.dt
ibcmd infobase --data <W>/ibcmd-free --db-path <W>/ib dump --user Администратор <W>/out/free.dt
ibcmd infobase --data <W>/ibcmd-restore --db-path <W>/restore restore --create-database <W>/out/free.dt
```

Без клиента `F_GETLK` с запросом `F_WRLCK` на весь `1Cv8.1CD` вернул `F_UNLCK`.
Тонкий клиент удержал `F_RDLCK` на байте `9223372036854775806`, длина 1; ядро вернуло
PID процесса `1cv8c`. После завершения клиента блокировка исчезла.

При открытом сеансе `dump` вернул 255 за 11,90 с, сообщил об ошибке исключительной
блокировки и обрезал заранее записанную цель до нуля байт. Без сеансов `dump` вернул 0
за 255,30 с, файл DT — 969 311 493 байта. Восстановление в отдельный пустой каталог
вернуло 0 за 109,41 с и создало `1Cv8.1CD` размером 2 019 942 400 байт.

Ключ `--user` относится к команде `dump` или `restore`: перед командой эта сборка
возвращала код 2 с ошибкой разбора параметра. Эти вызовы проверяют платформу напрямую.
Раннер должен проверить блокировку до запуска и передать утилите staging-файл.

Приёмка через исправленный раннер под `sudo` (uid 0), с явными
`providers.infobase.dump|restore: ibcmd` и той же копией базы:

```text
sudo v8-runner --config <W>/runner-project/v8project.yaml --json-message infobase dump --output <W>/out/runner-busy.dt
sudo v8-runner --config <W>/runner-project/v8project.yaml --json-message infobase restore --input <W>/out/free.dt --replace
sudo v8-runner --config <W>/runner-project/v8project.yaml --json-message infobase dump --output <W>/out/runner-free.dt
sudo v8-runner --config <W>/runner-restore-project/v8project.yaml --json-message infobase restore --input <W>/out/runner-free.dt --create
sudo v8-runner --config <W>/runner-restore-project/v8project.yaml --json-message infobase restore --input <W>/out/runner-free.dt --replace
```

При открытом реальном тонком клиенте (PID 1950) обе команды отказали за 0,13 с
с кодом 3, `infobase_busy`, PID держателя и `target_state: unchanged`.
Обёртка вызова `ibcmd` не зарегистрировала ни одного запуска; заранее записанный
DT остался неизменным. После закрытия клиента `F_GETLK` вернул `F_UNLCK`;
выгрузка завершилась с кодом 0 за 127,89 с, `published: true`.

Первая попытка создать базу с `restore --create-database --user Администратор`
отказала с кодом 255: в новой пустой базе ещё нет такого пользователя.
После исправления раннер передаёт учётные данные при замене существующей базы,
а при создании не передаёт `--user` и `--password`: пользователей приносит образ.
Создание в новый отдельный каталог завершилось с кодом 0 за 85,79 с,
`restored: true`, `target_state: created`.
Замена этой базы завершилась с кодом 0 за 100,88 с, `target_state: replaced`.
Итоговый `1Cv8.1CD` — 2 009 254 400 байт, входной DT — 969 311 493 байта.

## Designer: восстановление отсутствующей файловой базы с пользователями из DT (#663)

13.11.2026, Windows x64, Designer 8.3.27.2342. Входной DT (969 311 475 байт)
ранее снят с копии DemoTrd. Каждый прогон шёл в отдельном временном проекте
с отсутствующим `new-db` и отдельными `user: Администратор`, `password: ''`
в `v8project.local.yaml`.

```text
v8-runner --json-message infobase restore --create --input <demo.dt>
1cv8.exe DESIGNER /F <new-db> /N Администратор /GetConfigGenerationID /Out <log> /DisableStartupDialogs /DisableStartupMessages
```

С `/N Администратор` при создании Designer сообщил «Пользователь ИБ не идентифицирован».
Раннер вернул код 4, `restored: false`, `target_state: uncertain`; файл `1Cv8.1CD`
уже появился. При запуске `/RestoreIB` без отдельных реквизитов раннер вернул код 0,
`restored: true`, `target_state: created`. После загрузки Designer прочитал поколение
базы с `/N Администратор` (код 0); с несуществующим пользователем вернул код 1.
Повторный `--create` на восстановленной базе был отклонён раннером до запуска
платформы с кодом 2.

## Откат непринятого: `/RollbackCfg` и `ibcmd config reset`

Замер 08.10.2026. Задача: [#235](https://github.com/IngvarConsulting/v8-runner-rust/issues/235)
(`reset`). Платформа 8.3.27.2074, macOS (Darwin 27.0.0); файловая база, каждое состояние — на
своей копии каталога базы. Принятая база S1: `ibcmd infobase create --import=<configuration>
--apply --force`, затем расширение `Расширение1` из `tests/fixtures/designer/extension`
загружено и применено Конфигуратором. Изменения — как в разделе «Поколение после применения и
после загрузки без применения»: строка комментария в `ОбщийМодуль1` и `<Comment>` параметра
сеанса `Расш1_ПараметрСеанса1`. Признак непринятого — неравенство `ibcmd config save` и `config
save --db` (с `--extension` у расширения); токен читали Конфигуратор (Д,
`/GetConfigGenerationID`) и `ibcmd config generation-id` (И), первые восемь знаков.

```text
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /DisableStartupMessages /Out <f> -NoTruncate /RollbackCfg [-Extension Расширение1]
ibcmd infobase --data=<d> --db-path=<ib> config reset [--extension=Расширение1] [--user=<u> --password=<p>]
1cv8 DESIGNER … /LoadConfigFromFiles <W>/src1 [-files CommonModules/ОбщийМодуль1/Ext/Module.bsl]
1cv8 DESIGNER … /LoadConfigFromFiles <W>/ext1 -Extension Расширение1
ibcmd infobase … config import <W>/src1
```

**Справка.** У `ibcmd config reset` один свой ключ — `--extension=<extension> | -e <extension>`
(«Имя расширения конфигурации»), плюс общие `--user`, `--password`. Ключей про сеансы, `--force`
и подтверждения нет.

**Ответ команд.** Каждый удачный откат — rc=0 за 2,4–2,9 с у Конфигуратора и 4,3–4,5 с у
`ibcmd`; `/Out` — «Возврат к конфигурации БД успешно завершен», `ibcmd` — `[INFO] Возврат к
конфигурации базы данных...` / `[INFO] Возврат к конфигурации базы данных успешно завершен`.
Текст один и тот же, был ли что откатывать или нет.

**Основная конфигурация.** В S1 токен основной Д = И = `96232d5a`, расширения Д = И = `c4cac2b6`,
непринятого нет.

| состояние | непринятое до | токен до (Д = И) | откат | непринятое после | токен после (Д = И) |
| --- | --- | --- | --- | --- | --- |
| полная загрузка `/LoadConfigFromFiles` | есть | `103de839` | `/RollbackCfg` | нет | `96232d5a` |
| то же | есть | `5ef23626` | `config reset` | нет | `96232d5a` |
| `ibcmd config import` | есть | `d7d40c5e` | `/RollbackCfg` | нет | `96232d5a` |
| частичная загрузка (`-files`) | есть | `da1e9c6f` | `/RollbackCfg` | нет | `96232d5a` |

Токен возвращается к значению конфигурации базы данных, расширение не задето. Каждая загрузка
даёт новый токен, даже того же дерева (как в разделе о поколении).

**Расширение.**

| состояние | откат | непр. основной | непр. расширения после | токен расширения после, Д / И |
| --- | --- | --- | --- | --- |
| расширение загружено без применения (Д `c4cac2b6`, И `c1d14c75`) | `/RollbackCfg -Extension Расширение1` | нет | нет | `c4cac2b6` / `c4cac2b6` |
| то же | `config reset --extension=Расширение1` | нет | нет | `c4cac2b6` / `c4cac2b6` |
| основная и расширение загружены без применения | `/RollbackCfg` без `-Extension` | нет | **есть** | `c4cac2b6` / `c1d14c75` |
| то же | `config reset` без `--extension` | нет | **есть** | `c4cac2b6` / `c1d14c75` |
| только расширение загружено | `/RollbackCfg` без `-Extension` | нет | **есть** | `c4cac2b6` / `c1d14c75` |

Откат действует на одну цель: без ключа — только на основную, с ключом — только на названное
расширение. Токен основной при откате расширения не меняется. У `ibcmd` токен расширения
возвращается к применённому значению, у Конфигуратора он и не менялся.

**Нечего откатывать** (S1, всё применено): `/RollbackCfg`, `/RollbackCfg -Extension Расширение1`,
`config reset`, `config reset --extension=Расширение1` — rc=0, тот же текст успеха, токены
основной и расширения у обоих инструментов прежние, непринятого нет. Пустой откат от настоящего
по ответу команды не отличить.

**Нет цели.**

| случай | `/RollbackCfg` | `config reset` |
| --- | --- | --- |
| `-Extension НетТакого` / `--extension=НетТакого` | rc=1, «Операция не может быть выполнена, так как расширение конфигурации с указанным именем не найдено: НетТакого» / «Ошибка открытия расширения конфигурации» | rc=255, `[INFO] Возврат…` / «Расширение конфигурации не найдено.» |
| пустая база (`infobase create`, токен сорок нулей), основная | rc=0, текст успеха | rc=0, текст успеха; токен прежний |
| пустая база, `Расширение1` | rc=1, как выше | rc=255, как выше |
| расширение загружено впервые и ни разу не применено | rc=0, текст успеха | rc=0, текст успеха |

**Откат неприменённого ни разу расширения оставляет пустую регистрацию.** После отката
`ibcmd extension list` по-прежнему показывает `Расширение1` (`active: yes`, `hash-sum:
"AAAAAAAAAAAAAAAAAAAAAAAAAAA="`), токен расширения у обоих инструментов — сорок нулей, а
`config save --extension`, `config save --db --extension`, `/DumpCfg -Extension` и `/DumpDBCfg
-Extension` отвечают rc=255/1: «Файл не обнаружен '…/ConfigCAS/0000000000000000000000000000000000000000'».
До отката у такого расширения `config save --extension` проходил, `config save --db
--extension` уже отвечал rc=255, а Д давал сорок нулей.

**С открытым сеансом.** Держатель открыт за 25 с до отката; база — копия S1 с загруженной без
применения основной или расширением. Состояние читали после закрытия держателя.

| кто держит базу | `/RollbackCfg` [`-Extension`] | `config reset` [`--extension`] |
| --- | --- | --- |
| тонкий клиент `1cv8c ENTERPRISE /F <ib>` | rc=0, откатил; клиент жив | rc=0, откатил; клиент жив |
| Конфигуратор `1cv8 DESIGNER /F <ib>` | rc=1 за 1,9 с, «Ошибка блокировки информационной базы для конфигурирования.» / «Возможно, информационная база уже открыта Конфигуратором.»; непринятое осталось | rc=255 за 1,6 с, тот же текст; непринятое осталось |

У клиента блокировку проверили: `F_GETLK` (`F_WRLCK`, весь файл) на `1Cv8.1CD` до клиента —
`F_UNLCK`, при клиенте и после `/RollbackCfg` — `F_RDLCK pid=<клиент>`. Откат исключительного
доступа к базе не требует, мешает ему только «блокировка для конфигурирования».

**Диалоги и пользователи.**

- `/RollbackCfg` без `/DisableStartupDialogs`, `/DisableStartupMessages` и `-NoTruncate` — rc=0
  за 2,9 с, тот же текст, откатил; вопросов не задаёт.
- База с пользователем `Админ` (роль `Администратор`, создан внешней обработкой через
  `1cv8 ENTERPRISE /Execute`), основная загружена без применения:

| вызов | rc | исход |
| --- | --- | --- |
| `config reset` без `--user`, stdin `/dev/null` | — | «Для выполнения операции требуется аутентификация в информационной базе», затем `Имя пользователя: ` без конца; снят по таймауту 30 с |
| `config reset --user=Админ` без `--password` | 255 | `Пароль для 'Админ': `, «Идентификация пользователя не выполнена» |
| неверный `--password` | 255 | то же |
| `/RollbackCfg` без `/N` | 1 | за 2,1 с, `/Out` «Пользователь ИБ не идентифицирован» |
| `/N Админ /P … /RollbackCfg` | 0 | откатил, токен `96232d5a` |
| `config reset --user=Админ --password=…` | 0 | откатил, токен `96232d5a` |

Отказы непринятое не трогают.

**Агент.** В справочном корпусе (`references/1c/designer-agent`, `help config` агента 8.5.1.1150)
команды отката нет: группа `config` знает `dump-files`, `load-files`, `update-db-cfg`, `dump-cfg`,
`load-cfg`, `manage-cfg-support`, `sign-cfg`, `generation-id`, `extensions` и мобильные команды.
Живой агент не запускался.

**8.5.4 не замерена:** лицензии на этом Mac нет (см. раздел о поколении).

**Вывод для потребителей.**

- Откат — `/RollbackCfg` или `ibcmd config reset`; оба на всех замеренных случаях дают одно и то
  же: непринятое пропадает, токен основной возвращается к токену конфигурации базы данных,
  токен расширения у `ibcmd` — к применённому. Одна команда — одна цель: основная и каждое
  расширение откатываются отдельными вызовами.
- Код выхода и текст не говорят, было ли что откатывать: на применённой базе — rc=0 и тот же
  текст успеха. «Нечего откатывать» раннер может ответить только по признаку непринятого,
  снятому до отката (`config save` против `config save --db`).
- Своё от чужого признак непринятого не отличает. У основной различитель — токен: каждая запись
  даёт новый, поэтому токен, запомненный после своей загрузки и равный текущему, значит «после
  нас никто не писал»; другой токен — запись была чужая или ещё одна своя. У расширения так
  нельзя: токен `ibcmd` — по содержимому, а Конфигуратора — применённого, загрузка его не
  меняет.
- Откат неприменённого ни разу расширения не удаляет его, а оставляет пустую регистрацию, на
  которой отказывают сохранение и выгрузка расширения.
- Тонкий клиент откату не мешает: откат проходит при открытом сеансе и сеанс не завершает.
  Открытый Конфигуратор даёт отказ (rc=1 у Конфигуратора, rc=255 у `ibcmd`), отличимый только
  текстом.
- Если в базе есть пользователи, `ibcmd config reset` без `--user` не завершается, как `dump` и
  `restore` (#435); Конфигуратор без `/N` сразу отвечает rc=1.

## Удержание файловой базы на время команды

Замер 08.10.2026. Задача: [#468](https://github.com/IngvarConsulting/v8-runner-rust/issues/468)
(для #470). Платформа 8.3.27.2074, macOS (Darwin 27.0.0). 8.5.4 не замерена: лицензии на этом
Mac нет. Windows и Linux не мерены, стенда нет.

**Стенд.** Каждый опыт — на своей копии файловой базы. Базы две:

- из фикстуры `tests/fixtures/designer/configuration` (`ibcmd infobase create --import=<xml> --apply --force`);
- из той же фикстуры с пробой. В `ОбщийМодуль1` (сервер, вызов сервера) добавлена функция
  `Проба`, в модуль управляемого приложения — `ПриНачалеРаботыСистемы`. Функция по
  `ПараметрЗапуска` ставит или снимает блокировку сеансов (`УстановитьБлокировкуСеансов`),
  читает `ПолучитьБлокировкуСеансов()`, пишет итог в файл и завершает клиент.

Вошёл ли тонкий клиент, решает только этот файл. Ни «процесс жив», ни блокировки ядра этого не
показывают. Внешняя обработка через `/Execute` не подошла: ошибка компиляции модуля оставляет
клиент висеть с окном «1С:Предприятие», а текст ошибки есть только в журнале регистрации
`1Cv8Log/*.lgp`. Для интерактивного Конфигуратора записаны заголовки его окон
(`CGWindowListCopyWindowInfo`). Агент поднят так же, как в разделе «Разрыв сессии с агентом…».
Клиент SSH — OpenSSH с `SSH_ASKPASS` и пустой парой. Сессия начинается с `options set
--show-prompt=no --output-format=json`. Блокировки ядра снимали `F_GETLK` (`F_WRLCK`) по каждому
файлу каталога базы, перебирая диапазоны, как в разделе #435.

```text
1cv8 DESIGNER /F <ib> [/UC <код>] /AgentMode /AgentListenAddress 127.0.0.1 /AgentPort <p> /AgentSSHHostKey <key> /AgentBaseDir <dir>
1cv8 DESIGNER /F <ib> [/UC <код>] /DisableStartupDialogs /DisableStartupMessages /Out <f> /LoadConfigFromFiles <xml> | /RollbackCfg | /DumpConfigToFiles <dir>
1cv8 DESIGNER /F <ib> [/UC <код>] /Out <f>                                  # интерактивный
1cv8c ENTERPRISE /F <ib> [/UC <код>] /DisableStartupDialogs /DisableStartupMessages /Out <f> /C "get||<res>"
ibcmd infobase --data=<d> --db-path=<ib> config import <xml> | config apply --force | config reset | config generation-id | dump <f.dt>
```

### 1. Агент Конфигуратора после `common connect-ib`

| кто приходит, пока сессия агента подключена | rc | исход |
| --- | --- | --- |
| интерактивный `1cv8 DESIGNER /F <ib>` | — | процесс жив, окна «Ожидание запуска» и «Загрузка конфигурационной информации...», блокировок ядра не держит: ждёт |
| пакетный `/LoadConfigFromFiles <xml>` | 1 | за 2,0 с; `/Out` «Ошибка блокировки информационной базы для конфигурирования.» / «Возможно, информационная база уже открыта Конфигуратором.» |
| пакетный `/RollbackCfg` | 1 | то же |
| `ibcmd config import` | 255 | за 1,8 с, тот же текст |
| `ibcmd config apply --force` | 255 | то же |
| `ibcmd config reset` | 255 | то же |
| `ibcmd infobase dump` | 255 | то же |
| тонкий клиент | 0 | **вошёл**, код пробы выполнен, вышел за 3,6 с |
| вторая сессия SSH к тому же агенту | 255 у `ssh` | «shell request failed on channel 0»: вход проходит, shell не даётся. С блокировкой базы это не связано: состояния до `connect-ib` и после `disconnect-ib` здесь не сравнивались, а замер #296 видел тот же отказ shell второй сессии, пока первая выполняет команду, — это предел самого агента (одна сессия с shell за раз), а не следствие удержания базы |

После всех попыток сессия агента отвечает (`config generation-id` — `success`), блокировки
агента на месте. После `common disconnect-ib` (процесс агента жив) блокировок агента нет, и
проходят все из таблицы: GUI открывает окно «Конфигуратор - Конфигурация»,
`/LoadConfigFromFiles` и `/RollbackCfg` возвращают rc=0, `config import|apply|reset` и `dump` —
rc=0, тонкий клиент входит.

**Между командами.** Пока сессия подключена, агент держит базу между командами одной сессии.
Набор блокировок ядра после `connect-ib`, после `config generation-id` и через 5 с после него —
один и тот же. Отпускают базу три события, и после каждого уже через 1–2 с ни одной
блокировки агента нет:

- `common disconnect-ib`;
- разрыв сессии SSH без `disconnect-ib` (клиент убит);
- `kill -9` агента.

После этого `/RollbackCfg` — rc=0. Ложной занятости нет.

### 2. Блокировка начала сеансов файловой базы

**Где хранится.** Это файл `1Cv8.cdn` в каталоге базы. `УстановитьБлокировкуСеансов` (код
`K468`, сообщение `probe468`) создаёт его, и в каталоге больше ничего не меняется. Снятие
(`Установлена = Ложь`) файл удаляет. Содержимое — UTF-8 с BOM, 59 байт:

```text
{1,20261008190813,00010101000000,"probe468","K468","",0}
   начало         конец (пусто)   сообщение  код   параметр
```

**Ставится и снимается без клиента предприятия.** Если процесс раннера сам записал такой
файл (свои время, `"runner468"`, `"R468"`), платформа читает его как свою блокировку:
`ПолучитьБлокировкуСеансов()` у клиента с `/UC R468` отвечает `Установлена=Да
Начало=20261008190907 Код=R468 Сообщение=runner468`. Удаление файла снимает блокировку: следующий
клиент входит. У `ibcmd` ключей блокировки сеансов и `/UC` нет (`ibcmd help infobase`, `help
config`). В справке пакетного Конфигуратора тоже нет команды, которая ставит такую блокировку.

**Кого не пускает** (файл записан раннером, код `R468`):

| кто | без `/UC` | с `/UC R468` |
| --- | --- | --- |
| тонкий клиент | rc=1 за 3,2 с, `/Out` — только сообщение блокировки `runner468`; `/UC wrong` — так же | вошёл, rc=0 |
| пакетный Конфигуратор `/RollbackCfg` | rc=1 за 1,9 с, «Начало сеанса с информационной базой запрещено.» / `runner468` | rc=0, откат выполнен |
| интерактивный Конфигуратор | висит окно «Ожидание запуска»: ждёт снятия | открыт, окно «Конфигуратор - Конфигурация» |
| агент: процесс с `/AgentMode` | процесс поднимается и слушает порт; сессия SSH рвётся на входе: «Received disconnect … Начало сеанса с информационной базой запрещено. runner468 по причине: runner468», `ssh` rc=255 | `connect-ib`, `config generation-id`, `disconnect-ib` — `success` |
| `ibcmd config generation-id`, `config import`, `config apply --force`, `config reset`, `infobase dump` | **все rc=0**: блокировку `ibcmd` не видит | — |

- `/UC` при незаблокированной базе ничему не мешает: тонкий клиент и `/RollbackCfg` — rc=0.
- Блокировка не трогает уже открытые сеансы. Тонкий клиент, вошедший до записи файла, через
  10 с жив. Сессия агента, подключённая до записи, выполняет `config generation-id` и
  `disconnect-ib`. Новый `common connect-ib` в той же сессии получает ошибку
  `{"type":"error","error-type":"UnknownError","message":"Начало сеанса с информационной базой
  запрещено.\nrunner468\nпо причине:\nrunner468"}`.

**После `kill -9` того, кто поставил.** Тонкий клиент поставил блокировку (код `K9`) и остался
открыт; его убили `kill -9`. Файл `1Cv8.cdn` остался прежним, блокировка действует: тонкий клиент
отвечает rc=1, `/RollbackCfg` — rc=1 «Начало сеанса… запрещено.». Блокировка переживает
поставившего, пока файл кто-нибудь не удалит. `ibcmd config reset` и здесь — rc=0.

**Видна структурно.** Признак — наличие файла `1Cv8.cdn`, поля внутри разбираются. Коды выхода
отказ не различают: rc=1 у тонкого клиента и у Конфигуратора такой же, как при любой другой
ошибке. Отказ агента виден только в причине разрыва SSH, а после входа — в `message`;
`error-type` у него общий, `UnknownError`. Что ещё замерено:

| содержимое `1Cv8.cdn` | исход |
| --- | --- |
| конец в прошлом (`20000101000000`) | клиент входит, `Установлена=Нет`; **файл платформа удаляет** |
| начало в будущем (`29990101000000`) | клиент входит, `Установлена=Да` с этим началом |
| пустой код `""` | без `/UC` — rc=1; `/UC ""` клиента не пускает (висел до таймаута 25 с) — пустой код снять нельзя |
| мусор (`garbage`) | **никто не входит**: тонкий клиент rc=1 и Конфигуратор rc=1, «Ошибка формата потока» |

### 3. Блокировка конфигурирования: байты ядра

Блокировки, которые видит `F_GETLK` (`F_WRLCK`, перебор диапазонов) у одного держателя на
свежей копии базы. `RD`/`WR` — тип; `0x7FFFFFFFFFFFFFFE` — тот же байт, что в разделе #435.

| файл | тонкий клиент | интерактивный Конфигуратор | пакетный Конфигуратор (`/DumpConfigToFiles`, `/LoadConfigFromFiles`, `/RollbackCfg`) | агент после `connect-ib` | `ibcmd config import`, `config apply` |
| --- | --- | --- | --- | --- | --- |
| `1Cv8.1CD` | `RD` 0x7FFF…FE | `RD` 0x7FFF…FE | `RD` 0x7FFF…FE | `RD` 0x7FFF…FE | `RD` 0x7FFF…FE, у `apply` в конце `WR` |
| `1Cv8.1CD.cfl` | `WR` 1+10 | `WR` 1+10 | `WR` 1+10 | `WR` 1+10 | `WR` 0x7FFF…FE |
| **`1Cv8.cgr`** | **нет** | **`WR` 0x7FFF…FE** | **`WR` 0x7FFF…FE** | **`WR` 0x7FFF…FE** | **`WR` 0x7FFF…FE** |
| **`1Cv8.cgr.cfl`** | **нет** | **`WR` 1+3, 6+3** | **`WR` 1+3, 6+3** | **`WR` 1+3, 6+3** | **`WR` 1+3, 6+3** |
| `1Cv8.1CL`, `1Cv8snc.*`, `1Cv8tmp.*` | `RD` 0x7FFF…FE и `WR` 1+10 на `.cfl` | так же | так же | так же | `RD` на `1Cv8.1CL` |

- На `1Cv8.1CD` Конфигуратор и тонкий клиент держат один и тот же байт одного типа (`RD`).
  Отдельного байта «конфигурирования» на `1Cv8.1CD` нет, и по нему Конфигуратор от клиента не
  отличить.
- Различает их **`1Cv8.cgr`**: `F_GETLK` (`F_WRLCK`, весь файл) отвечает `F_WRLCK pid=<держатель>`,
  когда базу держат для конфигурирования, и `F_UNLCK`, когда нет. Держат её интерактивный,
  пакетный Конфигуратор, агент после `connect-ib`, `ibcmd config import|apply`. При одном тонком
  клиенте `F_UNLCK` или файла нет: в свежей копии `1Cv8.cgr` нет, пока базу не открывал
  Конфигуратор.
- Опыт с двумя держателями сразу. Тонкий клиент открыт, затем GUI Конфигуратор:
  - на `1Cv8.cgr` — `WR pid=<Конфигуратор>`;
  - на `1Cv8.1CD` — `RD pid=<клиент>`: `F_GETLK` называет одного держателя из нескольких.
  - После `kill -9` Конфигуратора на `1Cv8.cgr` снова нет блокировок.
- Пакетный Конфигуратор берёт `1Cv8.cgr` через 1,8 с после старта и держит до выхода, а `ibcmd`
  через 1,7 с. Агент берёт его на `connect-ib` и держит до `disconnect-ib` или разрыва.
  Процесс агента до `connect-ib` не держит ничего.

### Вывод для потребителей

- **Агент после `connect-ib` удерживает базу для конфигурирования.** Пока сессия подключена,
  отказывают все чужие, кто меняет конфигурацию или снимает `.dt`:
  - пакетный Конфигуратор — rc=1;
  - `ibcmd config import|apply|reset` и `infobase dump` — rc=255;
  - вторая сессия SSH к тому же агенту.

  Интерактивный Конфигуратор ждёт в окне «Ожидание запуска». Тонкий клиент входит: блокировка
  конфигурирования не исключительная. Удержание переживает команды сессии, а отпускается на
  `disconnect-ib`, разрыв SSH или `kill -9` агента — ложной занятости нет. Цена такая: все шаги
  команды должны идти через эту сессию. Свой пакетный Конфигуратор или `ibcmd` раннер на это
  время запустить не может, они откажут так же, как чужие.
- **Блокировка начала сеансов — файл `1Cv8.cdn`.** Раннер ставит её без клиента предприятия,
  записав файл, и снимает, удалив его. Она не пускает новых: тонкий клиент, пакетный и
  интерактивный Конфигуратор, агент. Для каждого из них `/UC <код>` открывает проход. От
  удержания у неё четыре изъяна:
  1. `ibcmd` её не видит: `config import|apply|reset` и `dump` проходят. От чужого `ibcmd` она
     не защищает.
  2. Она не трогает уже открытые сеансы.
  3. Переживает `kill -9` раннера: файл остаётся, база закрыта для всех без кода, пока его не
     удалят.
  4. Испорченный файл закрывает базу для всех. Пустой код через `/UC` не снять.

  Кроме того, она не пускает пользователей. Загрузке и откату это не нужно: им мешает только
  блокировка конфигурирования (раздел об откате). Чужой `1Cv8.cdn` перезаписывать нельзя: его
  мог поставить администратор.
- **Структурный признак «Конфигуратор открыт» — `F_GETLK` на `1Cv8.cgr`**, а не на `1Cv8.1CD`.
  Признак «есть сеанс» по-прежнему даёт `1Cv8.1CD` (раздел #435). Признак блокировки сеансов —
  наличие `1Cv8.cdn`. Коды выхода у всех отказов общие (1 и 255), различает их только текст.

## Блокировка начала сеансов в кластере и на автономном сервере

Замер 06.11.2026. Задача [#469](https://github.com/IngvarConsulting/v8-runner-rust/issues/469).
Платформа 8.3.27.2074, Windows 11. Кластер работал в отдельных процессах с собственным
реестром, портами и базой SQL Server. Для него сняли `.dt` с локальной копии DemoTrd
и восстановили в новую БД. У автономного сервера была своя файловая копия DemoTrd.
Во всех клиентских командах `<user>` — администратор ИБ с пустым паролем.

### Кластер

Воспроизведение стенда. `<p>` — каталог `bin` платформы,
`<work>` — отдельный рабочий каталог, `<copy>` — каталог
копии. Порты заранее проверяются. `<db>` — имя новой БД, одноимённого
SQL-логина с правами владельца этой БД и регистрации ИБ. `<cl>` и
`<ib>` — UUID из ответов `cluster list` и `infobase create`.
`<ras>` = `127.0.0.1:24692`.

До регистрации ИБ подготовили пустую БД и её владельца. Команды для новой БД
подавались через `sqlcmd -S localhost -d master -E -C -b -i <sql-файл>` или `-Q`.

```sql
IF DB_ID(N'<db>') IS NOT NULL OR SUSER_ID(N'<db>') IS NOT NULL
    THROW 51000, 'Refusing an existing DB or login', 1;
CREATE LOGIN [<db>] WITH PASSWORD=N'<db-pwd>', CHECK_POLICY=ON;
GO
CREATE DATABASE [<db>];
GO
ALTER AUTHORIZATION ON DATABASE::[<db>] TO [<db>];
```

```text
<p>\ragent.exe /agent /port 24690 /regport 24691 /range 24710:24720 /d "<work>\registry"
<p>\ras.exe cluster --port=24692 --monitor-port=24693 127.0.0.1:24690
<p>\rac.exe cluster list <ras>
<p>\rac.exe cluster admin register --cluster=<cl> --name=i469cluster --pwd=<cluster-pwd> --auth=pwd <ras>
<p>\rac.exe agent admin register --name=i469agent --pwd=<agent-pwd> --auth=pwd <ras>
<p>\rac.exe infobase create --cluster=<cl> --cluster-user=i469cluster --cluster-pwd=<cluster-pwd> --name=<db> --dbms=MSSQLServer --db-server=localhost --db-name=<db> --db-user=<db> --db-pwd=<db-pwd> --locale=ru --scheduled-jobs-deny=on --license-distribution=allow <ras>
<p>\1cv8.exe DESIGNER /F "<copy>" /N <user> /P "" /DisableStartupDialogs /DisableStartupMessages /Out "<work>\dump.log" /DumpIB "<work>\copy.dt" /Exit
<p>\1cv8.exe DESIGNER /S localhost:24691\<db> /DisableStartupDialogs /DisableStartupMessages /Out "<work>\restore.log" /RestoreIB "<work>\copy.dt" /Exit
```

`cluster list`, регистрация обоих администраторов и `infobase create`
вернули код `0`. Список показал один кластер с `port : 24691`,
создание вернуло `infobase : <ib>`. `/DumpIB` вернул `0`
и «Выгрузка информационной базы успешно завершена».

Клиент `/RestoreIB` сняли по лимиту 360 с, поэтому кода платформы нет.
`rac session list` ещё показывал `SystemBackgroundJob`, а SQL Server
выполнял `CREATE INDEX` в новой БД. Дождались завершения этой работы, после чего
`rac session terminate --cluster=<cl> <cluster-auth> --session=<uuid> <ras>`
вернул `0` для оставшегося сеанса клиента восстановления (`Designer`,
`hibernate : yes`, пустой пользователь). Новый пакетный Конфигуратор вошёл с
администратором ИБ, вернул `0` и записал в `/Out` тот же идентификатор
поколения, что и на файловой копии.

**Права и проверка состояния.** В списках `rac cluster admin list` и
`rac agent admin list` подтверждены оба зарегистрированных администратора.
Команды с `<cluster-auth>` получают
`--cluster-user=i469cluster --cluster-pwd=<cluster-pwd>`, с `<ib-auth>` —
`--infobase-user=<user> --infobase-pwd=`.

```text
<p>\rac.exe infobase update --cluster=<cl> --infobase=<ib> <auth> --sessions-deny=on --scheduled-jobs-deny=on "--denied-message=I469 maintenance" --permission-code=i469pass <ras>
<p>\rac.exe infobase info --cluster=<cl> --infobase=<ib> <cluster-auth> <ib-auth> <ras>
<p>\rac.exe infobase update --cluster=<cl> --infobase=<ib> <cluster-auth> <ib-auth> --sessions-deny=off --scheduled-jobs-deny=on --denied-message= --permission-code= <ras>
```

| `<auth>` для запрета | Код выхода | Вывод |
| --- | --- | --- |
| Без реквизитов, только `<ib-auth>` или неверный пароль кластера вместе с `<ib-auth>` | `−1` (`0xFFFFFFFF`) | `Администратор кластера не аутентифицирован` |
| `--agent-user=i469agent --agent-pwd=<agent-pwd>` | `−1` | `Ошибка разбора параметра: --agent-user=i469agent` |
| Только `<cluster-auth>` или он же с `--infobase-user=i469_missing --infobase-pwd=wrong` | `−1` | `Недостаточно прав пользователя на информационную базу …` |
| `<cluster-auth> <ib-auth>` | `0` | Пустой вывод |

`infobase info` до изменения показал `sessions-deny : off`. После успешного
запрета он вернул `0` и показал `sessions-deny : on`,
`denied-message : "I469 maintenance"`, `permission-code : "i469pass"` и
`scheduled-jobs-deny : on`. Последний флаг был включён уже при создании ИБ.
Проверка регламентных заданий ограничилась параметром управления и чтением его состояния.
Снятие запрета с двумя администраторами вернуло `0` с пустым выводом, повторный
`info` показал `sessions-deny : off`, пустые сообщение и код.
Флаг регламентных заданий оставили включённым. Результат по `--infobase-user` и
`--infobase-pwd` относится к 8.3.27.2074. В замере #180 у 8.5.4.1878 этих ключей нет.

Отдельный вызов `rac infobase update --cluster=<cl> --infobase=<ib> <auth> --scheduled-jobs-deny=on <ras>`
вернул `−1` с тем же отказом ИБ только с администратором кластера и `0`
с обоими администраторами. Оба списка и `infobase info` проверялись через
собственный RAS.

**Новые сеансы.** Для всех запусков использовали `<target>` =
`localhost:24691\<db>`. В пакетных командах `<uc>` отсутствовал,
равнялся `/UC wrongcode` или `/UC i469pass`.

```text
<p>\1cv8.exe DESIGNER /S <target> /N <user> /P "" <uc> /DisableStartupDialogs /DisableStartupMessages /Out "<work>\batch.log" /GetConfigGenerationID /Exit
<p>\1cv8.exe DESIGNER /S <target> /N <user> /P "" /Out "<work>\designer.log"
<p>\1cv8c.exe ENTERPRISE /S <target> /N <user> /P "" /DisableStartupDialogs /DisableStartupMessages /Out "<work>\thin.log"
<p>\rac.exe session list --cluster=<cl> --infobase=<ib> <cluster-auth> <ras>
```

Пакетный Конфигуратор до запрета вернул `0` и идентификатор поколения в
`/Out`. Под запретом без `/UC` и с неверным кодом вернул `1`
и «Начало сеанса с информационной базой запрещено.» с сообщением `I469 maintenance`.
С правильным `/UC i469pass` вернул `0` и тот же идентификатор.
Интерактивный Конфигуратор до запрета появился в списке сеансов с `app-id : Designer`.
Под запретом окно «Ожидание запуска» оставалось открытым 20 с, нового сеанса
`Designer` в списке не было. Оба процесса завершил стенд после наблюдения.
Естественного кода выхода для них нет.

До запрета тонкий клиент появился с новым UUID, `app-id : 1CV8C` и
`hibernate : no`. Под запретом `/Out` содержал `I469 maintenance`,
нового UUID в списке сеансов не было. Старый сеанс с `hibernate : yes` исключили по UUID.
Отдельный запуск с теми же ключами завершился сам с кодом `1` и тем же сообщением.

Агент запускался на том же адресе ИБ. Для пути к ключу и каталога агента использовали
ASCII-псевдоним `X:` временного каталога через `subst X: "<work>"`.
С путём к ключу, содержащим кириллицу, запуск завершался с кодом `0` и ошибкой
«Фатальная ошибка SSH-сервера: Ошибка установки ключа хоста» до открытия порта.

```text
ssh-keygen -q -t ed25519 -N "" -f X:\agent-host-ed25519
<p>\1cv8.exe DESIGNER /S <target> /Out "<work>\agent.log" /AgentMode /AgentListenAddress 127.0.0.1 /AgentPort 24694 /AgentSSHHostKey X:\agent-host-ed25519 /AgentBaseDir X:\agent-data
```

Клиент Paramiko подключался к `127.0.0.1:24694`, сверял ключ с
`agent-host-ed25519.pub`, вызывал `auth_password("<user>", "")`
и открывал shell через `invoke_shell()`. До запрета команды
`options set --show-prompt=no --output-format=json`, `common connect-ib`,
`config generation-id` и `common disconnect-ib` вернули
`"type": "success"`. Поколение совпало с пакетным прогоном.
Под запретом SSH дошёл до проверки ключа хоста, но на аутентификации клиент получил
`Authentication failed: transport shut down or saw EOF`. Shell не открылся, до
`common connect-ib` не дошли. `/Out` был пуст, процесс агента завершил стенд в обоих случаях.

**Авария владельца окна.** В отдельном процессе Python запустили приведённый
`infobase update … --sessions-deny=on` с обоими администраторами. После его кода
`0` процесс записал файл готовности и ждал. Независимый `infobase info`
подтвердил запрет, затем владелец был принудительно завершён (`Popen.terminate()`).
Новый `infobase info` вернул `0` с `sessions-deny : on`,
а новый пакетный Конфигуратор без кода снова вернул `1` с текстом запрета.
Независимый `infobase update … --sessions-deny=off` вернул `0`,
`info` показал выключенный запрет, следующий пакетный вход вернул `0`
и тот же идентификатор поколения.

Для пакетного Конфигуратора кластерный запрет пригоден как явное окно обслуживания.
Нужны RAS и два уровня учётных данных на проверенной версии, проверка состояния перед
изменением и явное снятие запрета. После сбоя потребуется отдельный вызов снятия.
`/UC` пропускает свой пакетный процесс. Новый агент без кода не вошёл.
Замер относится к началу сеансов. Сохранение уже открытых сеансов и рестарт
кластера в этой серии не проверялись.

### Автономный сервер

Windows, 1С 8.3.27.2074. Автономный сервер работал с копией DemoTrd. HTTP и SSH слушали только loopback, прямой шлюз для основных проб отключён. Регламентные задания отключены отдельно настройкой запуска.

```powershell
$P = 'C:\Program Files\1cv8\8.3.27.2074\bin'
$W = '<каталог опыта>'
ssh-keygen -t rsa -b 2048 -m PEM -N "" -f "$W\ssh-host"
& "$P\ibsrv.exe" "--data=$W\data" "--db-path=$W\ib" --name=probe469aut --http-address=localhost --http-port=24842 --ssh-address=localhost --ssh-port=24841 "--ssh-host-key=$W\ssh-host" --disable-direct-gate --schedule-jobs=deny
```

Для SSH использовали отдельный файл доверия. Свободную букву отобразили командой `subst Z: "$W\ssh-profile"`, из `Z:\` запустили `ibcmd`. В `Z:\etc\ssh\ssh_config` указали `Host 127.0.0.1` и `UserKnownHostsFile Z:/known_hosts`, в `Z:\known_hosts` записали `[127.0.0.1]:24841 ssh-rsa <открытый ключ собственного сервера>`. После прогона `subst Z: /D`. В команды просмотра и завершения сеансов подавали на stdin UTF-8 `Администратор\n\n`. Вторая строка задаёт пустой пароль.

```text
ibcmd --pid=<ibsrv-pid> session list
ibcmd --remote=ssh://127.0.0.1:24841 session list
ibcmd --pid=<ibsrv-pid> lock list
ibcmd --remote=ssh://127.0.0.1:24841 lock list
ibcmd --remote=ssh://127.0.0.1:24841 session terminate --session=<UUID> --error-message=probe469terminate
ibcmd --pid=<ibsrv-pid> session deny
ibcmd --pid=<ibsrv-pid> session allow
ibcmd --pid=<ibsrv-pid> lock set
ibcmd --pid=<ibsrv-pid> lock create
ibcmd --remote=ssh://127.0.0.1:24841 session deny
ibcmd --remote=ssh://127.0.0.1:24841 lock set
1cv8c ENTERPRISE /WS http://127.0.0.1:24842 /N Администратор /P "" /DisableStartupDialogs /DisableStartupMessages /Out <log>
```

- `session list` и `lock list` по PID и SSH с указанным stdin вернули 0. Вывод начинается с приглашений аутентификации. `session list` показал живой сеанс с `app-id: 1CV8C`, `user-name: Администратор` и `client-ip: 127.0.0.1`. `lock list` вывел поля `connection`, `session`, `object`, `locked` и `descr`, включая разделяемые блокировки ИБ и БД, открытые этим клиентом.
- При закрытом stdin оба просмотра по PID вернули Windows DWORD 4294967295 (−1) и «Идентификация пользователя не выполнена». `--user=Администратор` в командах просмотра вернул 2 и «Ошибка разбора параметра». SSH с неизвестным ключом и ответом `n` вернул 1 после запроса доверия.
- `session deny` и `lock set` через оба транспорта вернули 2 и «Указана неполная команда…». `session allow` и `lock create` проверены по PID с тем же результатом. Справка `ibcmd help session` перечисляет `info`, `list`, `terminate` и `interrupt-current-server-call`. `ibcmd help lock` перечисляет только `list`.
- `session terminate` по SSH для нового сеанса `3da44238-aef2-4e0f-9939-76757c3c9530` вернул 0 и только приглашения аутентификации. Следующий список сеансов вернул 0, UUID исчез, процесс клиента оставался жив. Новый запуск тонкого клиента вошёл без кода и появился в списке с UUID `43ee5608-e1f4-4a6b-b51c-65e867cd4285`.

**Файловая блокировка на тех же данных.** На остановленном `ibsrv` запустили штатный толстый клиент с внешней обработкой. Для сборки скопировали дерево `tests/fixtures/designer/external/processor` в рабочий каталог. `<root.xml>` — файл `ВнешняяОбработка1.xml` из этого дерева. В `ВнешняяОбработка1/Forms/Форма/Ext/Form.xml` добавили `<Events><Event name="OnOpen">ПриОткрытии</Event></Events>` перед `<Attributes>`. В `Ext/Form/Module.bsl` записали следующий модуль. В строке с путём замените `<work>` на абсолютный путь к каталогу опыта на машине клиента. Перед каждым запуском удаляйте результат предыдущего запуска того же режима.

```bsl
&НаКлиенте
Процедура ПриОткрытии(Отказ)
	Результат = ПробаНаСервере(ПараметрЗапуска);
	Запись = Новый ТекстовыйДокумент;
	Запись.УстановитьТекст(Результат);
	Запись.Записать("<work>\" + ПараметрЗапуска + ".result", КодировкаТекста.UTF8);
	ЗавершитьРаботуСистемы(Ложь);
КонецПроцедуры

&НаСервереБезКонтекста
Функция ПробаНаСервере(Режим)
	Попытка
		Если Режим = "set" Тогда
			Блок = Новый БлокировкаСеансов;
			Блок.Установлена = Истина;
			Блок.Начало = ТекущаяДата() - 10;
			Блок.Конец = ТекущаяДата() + 600;
			Блок.КодРазрешения = "R469";
			Блок.Сообщение = "probe469aut";
			УстановитьБлокировкуСеансов(Блок);
		ИначеЕсли Режим = "clear" Тогда
			Блок = ПолучитьБлокировкуСеансов();
			Блок.Установлена = Ложь;
			УстановитьБлокировкуСеансов(Блок);
		КонецЕсли;
		Блок = ПолучитьБлокировкуСеансов();
		Возврат Строка(Блок.Установлена) + "|" + Блок.КодРазрешения + "|" + Строка(Блок.Сообщение);
	Исключение
		Возврат "error|" + ОписаниеОшибки();
	КонецПопытки;
КонецФункции
```

```text
1cv8 DESIGNER /F <копия> /N Администратор /P "" /DisableStartupDialogs /DisableStartupMessages /LoadExternalDataProcessorOrReportFromFiles <root.xml> <probe.epf> /Out <log>
1cv8 ENTERPRISE /F <копия> /N Администратор /P "" /RunModeManagedApplication /DisableStartupDialogs /DisableStartupMessages /Execute <probe.epf> /C set /Out <log>
1cv8 DESIGNER /F <копия> /N Администратор /P "" /DisableStartupDialogs /DisableStartupMessages [/UC R469] /GetConfigGenerationID /Out <log>
```

Сборка обработки вернула 0. У запущенного отдельно клиента код завершения не снят. Обработка записала `Да|R469|probe469aut`, а платформа создала `1Cv8.cdn` со сроком действия с 10:09:22 до 10:19:32. Конфигуратор без `/UC` вернул 1 и «Начало сеанса с информационной базой запрещено.» / `probe469aut`. С `/UC R469` вернул 0 и 40-символьный идентификатор поколения.

Свежий `ibsrv` запустили с новым `--data` и прежним `--db-path`. Пока файловый запрет действовал, `ibcmd --pid=<pid> session list` с кодом 0 показал новый UUID `8a6b78a6-38c4-4a95-8121-5d13ac2ce859` и `app-id: 1CV8C` после запуска тонкого клиента без `/UC`. В этом снимке `user-name` ещё пуст. Успешный вход без `/UC` подтвердил следующий опыт с вызовом `get` через HTTP. Содержимое `1Cv8.cdn` осталось прежним. Для отдельного прогона раннера использовали такой проект.

```yaml
# v8project.yaml
workPath: build
format: DESIGNER
source-set:
  - name: main
    type: CONFIGURATION
    path: main
# v8project.local.yaml
infobases:
  origin:
    user: Администратор
    password: ''
    standalone:
      gate: 127.0.0.1:24841
      host-fingerprint: 'SHA256:<собственный ключ>'
      exchange: sftp
```

`v8-runner --workdir <проект> --config <проект>\v8project.yaml --json-message extensions list` вернул 0 и `ok: true`, `provider_dispatched: true`, `extensions: []` как в контрольном запуске, так и при действующем файловом запрете. Квитанция выбрала `agent` с `mode: gate`. Этот результат относится к запуску `ibsrv` поверх файла с готовой файловой блокировкой.

**Блокировка, выставленная внутри автономного сервера.** Ту же обработку запустили через HTTP `ibsrv`. Режим `get` только вызывает `ПолучитьБлокировкуСеансов()`. Режим `clear` получает объект, задаёт `Установлена = Ложь` и передаёт объект в `УстановитьБлокировкуСеансов`.

```text
1cv8c ENTERPRISE /WS http://127.0.0.1:24842 /N Администратор /P "" /DisableStartupDialogs /DisableStartupMessages /Execute <probe.epf> /C get /Out <log>
1cv8c ENTERPRISE /WS http://127.0.0.1:24842 /N Администратор /P "" /DisableStartupDialogs /DisableStartupMessages /Execute <probe.epf> /C set /Out <log>
1cv8c ENTERPRISE /WS http://127.0.0.1:24842 /N Администратор /P "" /DisableStartupDialogs /DisableStartupMessages /Execute <probe.epf> /C clear /UC R469 /Out <log>
```

- Первый `get` вернул 0 и `Нет||` при действующем файловом запрете. `set` вернул 0 и `Да|R469|probe469aut`. Журнал регистрации записал `_$InfoBase$_.SessionLockChange` в 10:12:18. Файловый `1Cv8.cdn` не изменился.
- После `set` новый прогон `v8-runner … --json-message extensions list` через SSH вернул 0, `ok: true`, `provider_dispatched: true` и `extensions: []`. Новый запуск тонкого клиента без `/UC` тоже вернул 0 и прочитал `Да|R469|probe469aut`. Журнал регистрации показал `_$Session$_.Start` и `_$Session$_.Authentication` для `1CV8C` в 10:12:24, после установки флага.
- `clear /UC R469` вернул 0 и `Нет|R469|probe469aut`. Журнал записал снятие флага в 10:12:44, файловый маркер не изменился.

В замере `ibcmd` подходит для наблюдения и принудительного завершения существующих сеансов. Управление запретом начала сеансов через `ibcmd` отсутствует. BSL-флаг можно поставить и прочитать, но проверенные новый тонкий клиент администратора и команда раннера через SSH прошли при выставленном флаге. Эти механизмы не дают раннеру проверенного удержания базы между шагами.

В повторе с `/WA-` у всех трёх запусков `set`, `get` и `clear /UC R469` те же коды 0 и значения. Журнал снова показал новый сеанс без `/UC` после установки флага (10:15:11 и 10:15:14), но записал «АутентификацияОС» для HTTP даже при `/WA-`. Вывод о допуске относится к проверенному администратору и каналу HTTP. При выставленном флаге `ibcmd --pid=<pid> lock list` с кодом 0 показал обычные разделяемые строки ИБ/БД, отдельной строки запрета начала сеансов в этом выводе не было.

## Инкрементальная сборка в постоянной базе сборки

Замер 08.10.2026. Задача: [#471](https://github.com/IngvarConsulting/v8-runner-rust/issues/471).
Платформа 8.3.27.2074, macOS 27.0 (arm64). Время — по стене, на один вызов, с запуском процесса.

**Вход.** `src_cfg` — фикстура `tests/fixtures/designer/configuration` (51 файл);
`src_cfg_mod` — она же с процедурой, дописанной в `CommonModules/ОбщийМодуль1/Ext/Module.bsl`.
Расширения — `tests/fixtures/designer/extension` (`Расширение1`), его копия с изменённым
`Comment` у `CommonModules/Расш1_ОбщийМодуль1.xml` и `Расширение2` — копия с новым именем,
префиксом `Расш2_` и новыми UUID своих объектов (UUID заимствованных прежние). Большая
конфигурация — фикстура и 10 000 общих модулей по ~6 КБ текста: 20 050 файлов, 157 МБ;
изменённая — с процедурой, дописанной в `Модуль05000`. Постоянная база — файловая база, в
которую основная конфигурация загружена один раз и не применена (без `/UpdateDBCfg`), как во
временной базе `make`.

**Как сравнивались пакеты.** Каждый пакет разобран в XML `ibcmd config export --file` на
пустой базе, как разбирает `convert`, и выгрузки сравнены `diff -r`. «Равно» ниже значит: все
файлы, кроме `ConfigDumpInfo.xml`, равны, а в `ConfigDumpInfo.xml` отличаются только атрибуты
`configVersion` — они разные у любых двух сборок, как в разделе «Сборка пакета из XML».
Контроль: пакет до частичной загрузки отличается от эталона ровно изменённым файлом.

**1. `ibcmd`: частичный импорт есть.** `ibcmd help config`: у `config import` подкоманда
`files` — `--base-dir=<каталог>` или `--archive=<путь>`, `--partial`, `--no-check`,
`--extension`, затем список файлов относительно базового каталога. Ключ `--out` есть только у
самой `config import`, не у `files`.

| вызов на постоянной базе | rc | исход |
| --- | --- | --- |
| `config import files --partial --base-dir=src_cfg_mod CommonModules/ОбщийМодуль1/Ext/Module.bsl` | 0 | изменение в базе, `generation-id` новый |
| то же без `--partial` (в списке один `.bsl`) | 0 | так же |
| затем `config save <f>.cf` (без `--db`) | 0 | пакет равен эталону |
| `config save --db <f>.cf` | 0 | 4 973 байта — пустая конфигурация базы данных: загруженное не применено. Для сборки `--db` не годится |
| `config import files --partial --out=<f> …` и `config import --out=<f> files …` | 0 | **`--out` молча пропущен**: файла нет, изменение записано в базу (`generation-id` сменился) |
| `config import --out=<f> src_cfg_mod` на базе с загруженной конфигурацией | 0 | пакет равен эталону; `generation-id` базы не меняется |

**2. Пакет после частичной загрузки равен пакету из свежей базы** — у обоих исполнителей.
Эталон — `/LoadConfigFromFiles src_cfg_mod` и `/DumpCfg` в свежей базе.

| путь в постоянной базе с `src_cfg` | равен эталону |
| --- | --- |
| Конфигуратор: `/LoadConfigFromFiles src_cfg_mod -partial -listFile <список>` (без `-updateConfigDumpInfo`), `/DumpCfg` | да |
| Конфигуратор: `/LoadConfigFromFiles src_cfg_mod -files "CommonModules/ОбщийМодуль1/Ext/Module.bsl" -partial`, `/DumpCfg` | да |
| Конфигуратор: полная `/LoadConfigFromFiles src_cfg_mod` поверх загруженной, `/DumpCfg` | да |
| `ibcmd`: `config import files --partial`, `config save` | да |
| `ibcmd`: полный `config import src_cfg_mod` поверх загруженной, `config save` | да |
| `ibcmd config import --out` в свежей базе | да |
| база Конфигуратора, догружена `ibcmd import files --partial` (свой `--data`), `ibcmd config save` | да |
| база `ibcmd`, догружена Конфигуратором `-partial -listFile`, `/DumpCfg` | да |
| большая: Конфигуратор `-partial -listFile` и полная перезагрузка; `ibcmd` `files --partial`, `--out` на загруженной базе и полный реимпорт — против `/DumpCfg` свежей базы | да, все 20 051 файл выгрузки |

`ConfigDumpInfo.xml` источника Конфигуратор без `-updateConfigDumpInfo` не тронул. **Повтор
без изменений побайтно стабилен**: два `/DumpCfg` подряд одной базы дают один и тот же файл
(`sha1` равны), два `config save` — тоже; на фикстуре и на большой. Полная перезагрузка тех
же исходников байты меняет.

**3. Время.**

| шаг | Конфигуратор, фикстура | `ibcmd`, фикстура | Конфигуратор, большая | `ibcmd`, большая |
| --- | --- | --- | --- | --- |
| создание базы | 1,8–2,0 с | 4,5–4,7 с | 1,9 с | 4,3–7,3 с |
| полная загрузка в пустую базу | 2,9–3,3 с | 5,3 с | 34–36 с | 25 с |
| пакет из базы (`/DumpCfg`, `config save`) | 2,5–3,1 с | 4,5–4,8 с | 12–13,5 с | 14 с |
| частичная загрузка одного модуля | 2,8 с | 5,1 с | 4,7 с | 10,2 с |
| полная загрузка поверх загруженной | 2,9–3,0 с | 5,3 с | 47 с | 24 с |
| **свежая база** (создание, загрузка, пакет; у `ibcmd` — создание и `--out`) | **7,9 с** | **9,9 с** | **49,9 с** | **31,5 с** |
| **постоянная база, без изменений** (только пакет) | **2,6 с** | **4,6 с** | **13,5 с** | **14,1 с** |
| **постоянная база, один модуль** (частичная и пакет) | **5,3 с** | **9,9 с** | **16,9 с** | **24,4 с** |
| постоянная база, полная перезагрузка и пакет | 5,4 с | 10,0 с | 58,8 с | 45,4 с |
| `ibcmd config import --out` на постоянной базе | — | 4,8 с | — | 25,4 с |

Каждый вызов `ibcmd` несёт ~4,5 с постоянной цены запуска, поэтому на фикстуре частичный путь
`ibcmd` (два вызова) не быстрее свежей базы. Полная перезагрузка в постоянную базу медленнее
загрузки в свежую.

**4. Расширения.** Все вызовы — rc=0.

| случай | Конфигуратор | `ibcmd` |
| --- | --- | --- |
| загрузка расширения в базу с основной | `/LoadConfigFromFiles src_ext1 -Extension Расширение1`, 2,9 с | `config import --extension=Расширение1 src_ext1` (без `--out` — в базу), 5,1 с |
| частичная загрузка расширения | `/LoadConfigFromFiles src_ext1_mod -partial -listFile <список> -Extension Расширение1`, 2,9 с | `config import files --partial --extension=Расширение1 --base-dir=src_ext1_mod CommonModules/Расш1_ОбщийМодуль1.xml`, 6,0 с |
| пакет расширения после частичной | `/DumpCfg <f>.cfe -Extension Расширение1` — равен свежей сборке | `config save --extension=Расширение1 <f>.cfe` — равен |
| второе расширение в той же базе | `Расширение2` загружено, оба пакета собираются, `Расширение1` после этого равно прежнему | так же; `config extension list` показывает оба |
| основная после загрузки расширений | `/DumpCfg` равен эталону | `config save` равен эталону |
| расширение в пустой базе без основной | загрузка проходит | загрузка и `config save --extension` проходят, пакет равен исходникам |

Пакеты расширения Конфигуратора и `ibcmd` равны между собой по выгрузке. Повторный
`/DumpCfg -Extension` одной базы побайтно **не** стабилен, в отличие от основной.

**5. Смена версии платформы на macOS.** Лицензии 8.5.4 на этом Mac нет. На копиях
постоянных баз 8.3.27 (Конфигуратора и `ibcmd`):

- `1cv8` 8.5.4.1878 `/DumpCfg` и `/LoadConfigFromFiles … -partial` — rc=1 за 22–24 с, `/Out`:
  «Не найдена лицензия. Не обнаружен ключ защиты программы или полученная программная лицензия!»;
- `ibcmd` 8.5.4.1878 `config generation-id`, `config save`, `config import files --partial`,
  `infobase create` печатают успех (`save` пишет пакет, равный эталону), но процесс не
  завершается за 180 с и снят по тайм-ауту; повтор с новым `--data` не печатает и ответа;
- после этого 8.3.27 открывает обе базы как прежде (`generation-id`, `config save`,
  `/DumpCfg` — rc=0, пакет равен эталону); заголовок `1Cv8.1CD` — та же версия формата.

**EDT на macOS.** Под `/Applications/1C/1CE` установлен только запускатель
`1c-edt-start` 2025.2.1. Замеры EDT выполнены на Windows, см. ниже.

**Попутно: `ibcmd config export --file` с потоками по умолчанию нестабилен.** Разбор формой
`convert` (без `--threads`) падал на исправном пакете: на фикстуре 4 из 38 вызовов rc=255
(«Ошибка при выполнении файловой операции '<пакет>'. 22(0x00000016): Invalid argument» или
«Неверный формат хранилища данных '<пакет>'»), на большой — 10 из 10 (rc=255 тем же текстом
или снятие процесса сигналом), успев выгрузить от 1 542 до 20 047 файлов. С `--threads=1` —
16 из 16 успешно (большая — 85–114 с). Тот же пакет разбирается с `--threads=1`, а пакет
фикстуры — и повторным вызовом без ключа, то есть ломается разбор, а не пакет; свежая пустая
база для разбора не помогает.

```text
ibcmd help config
1cv8 CREATEINFOBASE "File='<W>/dP'" /Out …
1cv8 DESIGNER /DisableStartupDialogs /DisableStartupMessages /IBConnectionString File=<W>/dP /LoadConfigFromFiles <W>/src_cfg /Out … -NoTruncate
1cv8 DESIGNER … /IBConnectionString File=<W>/dP /LoadConfigFromFiles <W>/src_cfg_mod -partial -listFile <W>/list_mod.txt /Out …
1cv8 DESIGNER … /IBConnectionString File=<W>/dP2 /LoadConfigFromFiles <W>/src_cfg_mod -files "CommonModules/ОбщийМодуль1/Ext/Module.bsl" -partial /Out …
1cv8 DESIGNER … /IBConnectionString File=<W>/dP /DumpCfg <W>/pk/D_pers_part.cf /Out …
1cv8 DESIGNER … /IBConnectionString File=<W>/dP2 /LoadConfigFromFiles <W>/src_ext1_mod -partial -listFile <W>/list_ext.txt -Extension Расширение1 /Out …
1cv8 DESIGNER … /IBConnectionString File=<W>/dP2 /DumpCfg <W>/pk/D_pers_ext1_part.cfe -Extension Расширение1 /Out …
ibcmd infobase --data <W>/iP/data --db-path <W>/iP/ib create
ibcmd config --data <W>/iP/data --db-path <W>/iP/ib import <W>/src_cfg
ibcmd config --data <W>/iP/data --db-path <W>/iP/ib import files --partial --base-dir=<W>/src_cfg_mod CommonModules/ОбщийМодуль1/Ext/Module.bsl
ibcmd config --data <W>/iP/data --db-path <W>/iP/ib save <W>/pk/I_pers_part.cf
ibcmd config --data <W>/iO/data --db-path <W>/iO/ib import files --partial --base-dir=<W>/src_cfg_mod --out=<W>/pk/I_fo.cf CommonModules/ОбщийМодуль1/Ext/Module.bsl   # rc=0, файла нет, база изменена
ibcmd config --data <W>/iP/data --db-path <W>/iP/ib import --extension=Расширение1 <W>/src_ext1
ibcmd config --data <W>/iP/data --db-path <W>/iP/ib import files --partial --extension=Расширение1 --base-dir=<W>/src_ext1_mod CommonModules/Расш1_ОбщийМодуль1.xml
ibcmd config --data <W>/iP/data --db-path <W>/iP/ib save --extension=Расширение1 <W>/pk/I_pers_ext1_part.cfe
ibcmd config --data <W>/unpack/data --db-path <W>/unpack/ib export --threads=1 --file=<пакет> <каталог>
```

**Вывод для потребителей.**

- Инкрементальная сборка в постоянной базе возможна у обоих исполнителей и даёт тот же пакет
  по содержимому, что свежая база: Конфигуратор — `/LoadConfigFromFiles <каталог> -partial
  -listFile <список>` (или `-files … -partial`) и `/DumpCfg`; `ibcmd` — `config import files
  --partial --base-dir=<каталог> <файлы>` и `config save` **без `--db`**. Так же для
  расширений (`-Extension`, `--extension`); несколько расширений в одной базе не мешают ни
  друг другу, ни основной. Базу одного исполнителя другой догружает и собирает.
- Выигрыш — у Конфигуратора: на большой конфигурации 49,9 с → 16,9 с при одном изменённом
  модуле и 13,5 с без изменений; на фикстуре 7,9 → 5,3 с. У `ibcmd` — 31,5 → 24,4 с на
  большой (`config save` один стоит 14 с) и ничего на фикстуре: каждый вызов несёт ~4,5 с
  запуска. `config import --out` на постоянной базе экономит только создание базы.
- Цепочка исполнителей `make` с постоянной базой: Конфигуратор первым (частичная загрузка и
  `/DumpCfg`), `ibcmd` — запасным (`import files --partial` и `config save`). Полная
  перезагрузка в постоянную базу медленнее свежей базы: при неизвестном списке изменений
  дешевле свежая база или `ibcmd config import --out`. `--out` нельзя сочетать с `files`:
  ключ молча пропускается, и импорт пишет в базу.
- Без изменений пакет основной конфигурации из той же базы побайтно повторяется у обоих
  исполнителей, так что «не изменилось» по байтам пакета возможно, пока базу не перезагружали
  целиком; у пакета расширения Конфигуратора — нет.
- Результаты Windows для EDT, смены платформы и структурных изменений приведены ниже.
- Разбор `ibcmd config export --file` с потоками по умолчанию на этом Mac ломается, на больших
  пакетах — всегда; `--threads=1` проходит.

### Проверка однопоточного разбора на Windows (#476)

Замер 06.11.2026 на Windows 11 (сборка 26100), `ibcmd` 8.3.27.2074.
Вход — `tests/fixtures/designer/configuration` с 10000 добавленными общими модулями
по 5964 байта BSL. Раннер собрал один CF размером 16037146 байт
(SHA-256 `e2dbd51300ba438007c504aed682c19ab53ffece50e890ce56a1e79999adc58e`) за 116,65 с.
В проекте объявлен набор `main` формата Designer, база проекта отсутствует. Обе команды
создают собственные временные базы раннера. Пути `<выход>` лежат вне каталога проекта.

```text
v8-runner --json-message convert main --to package --output <выход>/large.cf
v8-runner --json-message convert <выход>/large.cf --to xml --output <выход>/xml-NN
```

Контрольный разбор на `9fb39996` без `--threads` занял 15,12 с и завершился кодом 4
у раннера (код 1 у `ibcmd`). С `--threads=1` все 10 последовательных разборов того же CF
завершились кодом 0 за 57,06–83,11 с каждый. Для каждого прогона использовали новый
каталог. `Configuration.xml`, XML-описания и непустые файлы `Module.bsl` содержали все
10000 ожидаемых модулей, исполнитель — `ibcmd`. После каждого вызова временная база удалена.

### Повторная сборка проекта EDT на Windows (#472)

Замер 06.11.2026 на Windows с платформой 8.3.27.2342 и EDT 2026.2.2.21
(JDK 25.0.4.1). Проект EDT импортирован из `tests/fixtures/designer/configuration`,
дополненной 128 общими модулями из XML-выгрузки копии демонстрационной УТ.
У проекта свой `workPath`. Пакеты и контрольные выгрузки находятся вне исходников.

```text
v8-runner --json-message --config <проект> make main --output <выход>/initial.cf --full
v8-runner --json-message --config <проект> make main --output <выход>/warm.cf
# Дописать комментарий в src/CommonModules/БТС/Module.bsl проекта EDT.
v8-runner --json-message --config <проект> make main --output <выход>/partial.cf
v8-runner --json-message --config <проект> make main --output <выход>/full.cf --full
v8-runner --json-message --config <проект> convert <выход>/partial.cf --to xml
v8-runner --json-message --config <проект> convert <выход>/full.cf --to xml
```

Все команды завершились кодом 0. Первая полная сборка заняла 83,84 с,
сборка без изменений (`unchanged`) — 4,52 с. В первом сравнении изменённого
модуля получены 59,62 с для `partial` и 59,28 с для `full`. После разбора
двух CF через `ibcmd` совпали пути и хеши всех 306 файлов за вычетом
`ConfigDumpInfo.xml`. Контрольный комментарий присутствовал в переведённом модуле.

В каждой из трёх дополнительных пар меняли один модуль и собирали сначала
`partial`, затем `full` из тех же исходников. Полное время команды, в секундах:

| пара | partial | full |
| --- | ---: | ---: |
| 1 | 72,02 | 93,26 |
| 2 | 66,93 | 73,95 |
| 3 | 69,58 | 106,49 |
| медиана | 69,58 | 93,26 |

После включения #523 повтор без изменений занял 8,49 с, частичная сборка — 68,28 с,
полная — 70,61 с. После разбора обоих пакетов снова совпали все 306 файлов за тем же
исключением. Контрольный комментарий присутствовал в модуле из частичного CF.

На этой платформе успешный `/DumpCfg` менял mtime файла `1Cv8.1CD` при прежних
идентификаторе файла и размере. Это наблюдалось после полной сборки при выгрузке
из базы конфигурации без `/UpdateDBCfg`.

### Доля экспорта EDT в сборке на Windows (#471)

Замер 16.11.2026. Windows 11 (26100), Конфигуратор 8.3.27.2342, офлайн EDT 2026.2.2.21,
Axiom JDK 25.0.4.1, раннер 0.17.4 из `cde7f1b9` (сборка `cargo build --locked
--bin v8-runner`). К `tests/fixtures/designer/configuration` добавили 256 общих
модулей `BenchModule0001`–`BenchModule0256`, по 80 коротких функций на модуль.
У каждого объекта отдельный UUID. Описания сделаны по образцу
`CommonModules/ОбщийМодуль1.xml`, имена добавлены в `Configuration.xml`.
Установку EDT распаковали в каталог замера. JVM запускали с `-Xmx1600m` и
`-XX:ActiveProcessorCount=4`. Набор `main` имеет формат EDT и путь
`configuration` внутри нового проекта, без подключённой базы. В проекте 564
файла, около 2,1 МБ. В `tools.edt_cli.path` указан распакованный `1cedtcli.exe`,
`tools.edt_cli.interactive-mode` задан как `false`. Импорт завершился кодом 0
за 46,66 с.

```text
1cedtcli -v -data <ws-import> -timeout 240 -command import --configuration-files <xml> --project <project>/configuration --version 8.3.27.2342
# V8TR_ACTION_LOG_FILE указывает на отдельный журнал каждой команды.
v8-runner --log-level debug --json-message --config <project>/v8project.yaml make main --output <out>/initial.cf --full
v8-runner --log-level debug --json-message --config <project>/v8project.yaml make main --output <out>/warm.cf
# Дописать комментарий в configuration/src/CommonModules/BenchModule0128/Module.bsl.
v8-runner --log-level debug --json-message --config <project>/v8project.yaml make main --output <out>/partial.cf
v8-runner --log-level debug --json-message --config <project>/v8project.yaml make main --output <out>/full-edit.cf --full
v8-runner --log-level debug --json-message --config <project>/v8project.yaml convert <cf> --to xml --output <xml-cf>
```

Полное время — от запуска до выхода раннера. Время EDT — от `running process`
до `process finished` в журнале того же `make` для отдельного процесса
`1cedtcli -data <ws-make> -command export --project <project>/configuration --configuration-files <xml-stage>`
с учётом запуска JVM. Доля — время экспорта, делённое на полное время команды.

| Сценарий | Режим | Код `make` | Полное время, с | Код EDT | Экспорт, с | Доля |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Первая сборка в свежей базе | `full` | 0 | 53,102 | 0 | 44,988 | 84,7% |
| Повтор без изменений | `unchanged` | 0 | 1,829 | — | — | 0% |
| Правка одного модуля | `partial` | 0 | 37,788 | 0 | 33,705 | 89,2% |
| Свежая база после той же правки, `--full` | `full` | 0 | 57,482 | 0 | 49,391 | 85,9% |

Без изменений из платформенных процессов запускался только `/DumpCfg`. После
правки BSL экспорт EDT всё равно выполнялся. В этом одиночном сравнении частичная
сборка была быстрее полной на 19,69 с. Из них 15,69 с пришлись на разницу времени
самого экспорта, поэтому этот результат включает разброс EDT.

Четыре разбора `convert` вернули код 0 за 6,94, 6,42, 5,22 и 5,31 с в порядке
таблицы. За вычетом `ConfigDumpInfo.xml` сравнили пути и SHA-256 всех 562
файлов. Первая и неизменная сборки совпали. После правки от первого CF отличался
только `CommonModules/BenchModule0128/Ext/Module.bsl` с контрольным комментарием.
Частичный и полный CF после правки совпали по той же проверке. EDT при экспорте
сообщал об отсутствии содержимого общей картинки из фикстуры.

### База сборки на границах версий

Замер 07.11.2026 при приёмке [#526](https://github.com/IngvarConsulting/v8-runner-rust/pull/526). Windows, 8.3.24.1819, 8.3.27.2342 и 8.5.4.2028, Конфигуратор и `ibcmd` (`providers.make`), набор формата Конфигуратора: выгрузка пустой базы этой платформы и один справочник с двумя модулями.

```text
v8-runner --config <проект>/v8project.yaml --json-message make main --output <выход>.cf [--full]
```

На всех шести сочетаниях код 0 и один и тот же исход:

| Шаг | `build.mode` | Причина |
| --- | --- | --- |
| `--full` | `full` | `full requested` |
| Без изменений | `unchanged` | `source files are unchanged` |
| Правка модуля | `partial` | `source files changed` |
| Удалён один модуль объекта, затем последний | `full` | `no safe partial load for the existing configuration` |

Пакеты частичной и полной сборки после разбора в XML совпали по путям и SHA-256 без `ConfigDumpInfo.xml` на каждом сочетании. Удалённые модули в пакет не попали, в том числе на 8.5.4.2028, где полная загрузка поверх базы единственный модуль не удаляет: при таком удалении база сборки создаётся заново. Набор маленький, 5 файлов, поэтому время и большие конфигурации этот замер не оценивает. В этой матрице проверяли только основную конфигурацию формата Конфигуратора.

### Прямой переход той же базы сборки с 8.3.27 на 8.5.4 (#471)

Замер 16.11.2026. Windows 11 (26100). Источник — `tests/fixtures/designer/configuration` из
`cde7f1b9`. Конфигуратор 8.3.27.2342 создал файловую базу `seed` и загрузил XML
без `/UpdateDBCfg`. После завершения процессов из базы скопировали только
`1Cv8.1CD` в отдельный каталог для каждого исполнителя. SHA-256 каждой копии
перед прогоном совпал с оригиналом базы сборки. Список файлов записан в UTF-8 с BOM.

```text
1cv8 CREATEINFOBASE "File='<W>/seed'" /DisableStartupDialogs /DisableStartupMessages /Out <log>
1cv8 DESIGNER /F <W>/seed /DisableStartupDialogs /DisableStartupMessages /LoadConfigFromFiles <xml> /Out <log>
1cv8 DESIGNER /F <W>/seed /DisableStartupDialogs /DisableStartupMessages /DumpCfg <cf> /Out <log>
# У следующих команд платформа 8.5.4.2028. В list.txt одна строка CommonModules/ОбщийМодуль1/Ext/Module.bsl.
1cv8 DESIGNER /F <W>/designer-migration /DisableStartupDialogs /DisableStartupMessages /DumpCfg <cf> /Out <log>
1cv8 DESIGNER /F <W>/designer-migration /DisableStartupDialogs /DisableStartupMessages /LoadConfigFromFiles <xml-edit> -partial -listFile <list.txt> /Out <log>
1cv8 DESIGNER /F <W>/designer-migration /DisableStartupDialogs /DisableStartupMessages /DumpCfg <cf-edit> /Out <log>
ibcmd config --data <data> --db-path <W>/ibcmd-migration generation-id
ibcmd config --data <data> --db-path <W>/ibcmd-migration save <cf>
ibcmd config --data <data> --db-path <W>/ibcmd-migration import files --partial --base-dir=<xml-edit> CommonModules/ОбщийМодуль1/Ext/Module.bsl
ibcmd config --data <data> --db-path <W>/ibcmd-migration save <cf-edit>
```

Все команды завершились кодом 0. На 8.3.27.2342 создание, полная загрузка и
выгрузка заняли 6,59, 8,53 и 5,67 с. В таблице указано время каждого вызова
8.5.4.2028 по стене.

| Операция в копии базы 8.3.27 | Конфигуратор, с | `ibcmd`, с |
| --- | ---: | ---: |
| Чтение `generation-id` | — | 12,12 |
| Первый CF из копии | 67,54 | 5,01 |
| Частичная загрузка правки одного модуля | 5,84 | 7,20 |
| CF после частичной загрузки | 2,92 | 7,79 |

Конфигуратор для первого CF сообщил «Сохранение конфигурации успешно завершено»,
`ibcmd generation-id` вернул непустой идентификатор. Контрольная свежая база
8.5.4.2028 дала коды 0 за 3,27 с (создание), 3,81 с (полная загрузка XML с
правкой) и 3,85 с (выгрузка CF).

CF до правки из трёх баз были побайтно одинаковыми (114 991 байт). Контрольный
разбор `ibcmd config --data <data> --db-path <db> export --threads=1 --file=<cf> <xml>`
на 8.5.4.2028 завершился кодом 0 для исходного CF и первого CF Конфигуратора
(5,09 и 6,08 с). Повтор разбора побайтно одинакового первого CF `ibcmd` с тем же
`--data` прервали на 120 с. Для пакетов с правкой использовали отдельный `--data`
на каждый вызов. Разбор свежего CF, частичного CF Конфигуратора и частичного CF
`ibcmd` завершился кодом 0 за 30,96, 42,81 и 28,50 с.

В трёх выгрузках с правкой совпали пути всех 51 файла. В `ConfigDumpInfo.xml`
различались только `configVersion`. В обеих частичных сборках BSL с правкой
совпал со свежей сборкой. Из остальных файлов по SHA-256 отличался только
`CommonForms/Форма/Ext/Form.xml`. В обоих CF из базы 8.3.27 форма
сохранила строки `<WindowOpeningMode>DontBlock</WindowOpeningMode>` и
`<Group>Vertical</Group>`, а свежая загрузка тех же исходников в 8.5.4 их
опустила. Равенство пакетов после частичной и полной загрузок из замера на
одной версии нельзя переносить на этот переход.

Оба исполнителя 8.5.4.2028 открыли копию 8.3.27.2342 и собрали CF из неё до и
после частичного обновления. Обратный переход не измеряли.

Для проверки политики раннера той же сборкой `cde7f1b9` дважды выполнили
`v8-runner --log-level debug --json-message --config <проект>/v8project.yaml make main --output <cf>`
на неизменном наборе XML и в одном `workPath`. Между вызовами изменили
`tools.platform.version` и путь установки с 8.3.27.2342 на 8.5.4.2028. Обе
команды вернули код 0 за 4,75 и 8,23 с. Первый ответ содержал режим `full` и
причину `new build infobase`. На 8.5.4 раннер создал свежую базу, полностью
загрузил XML и вернул `full` с причиной `platform version changed`. Это
решение раннера закреплено в правиле
`INV.USE-CASES.MAKE-BUILDS-PACKAGES-FROM-SOURCES-IN-THE-BUILD-INFOBASE`.

### Переименование и удаление целого объекта в базе сборки (#471)

Замер 16.11.2026. Windows 11 (26100), 8.5.4.2028. В фикстуру добавили
общий модуль `ProbeTarget471` с BSL, отдельным UUID и без ссылок из других
объектов. Конфигуратор создал базу, полностью загрузил XML и выгрузил CF за
2,12, 2,59 и 2,03 с. Исходный CF разобрали за 3,85 с. Коды 0, конфигурацию
к базе данных не применяли. Для каждого частичного прогона скопировали
`1Cv8.1CD` этой базы в отдельный каталог.

При переименовании сохранили UUID и BSL, заменили имя на
`ПробаПереименования471` в `Configuration.xml` и XML объекта и перенесли
XML и BSL на новые пути. В список для частичной загрузки включили
`Configuration.xml`, `CommonModules/ПробаПереименования471.xml` и
`CommonModules/ПробаПереименования471/Ext/Module.bsl`. При удалении исключили
объявление из `Configuration.xml` и файлы объекта из исходников. В список
загрузки включили только `Configuration.xml`. Оба списка для Конфигуратора
записали в UTF-8 с BOM.

```text
1cv8 DESIGNER /F <copy> /DisableStartupDialogs /DisableStartupMessages /LoadConfigFromFiles <xml> -partial -listFile <list> /Out <log>
1cv8 DESIGNER /F <copy> /DisableStartupDialogs /DisableStartupMessages /DumpCfg <cf> /Out <log>
ibcmd config --data <data> --db-path <copy> import files --partial --base-dir=<xml> <files…>
ibcmd config --data <data> --db-path <copy> save <cf>
ibcmd config --data <data> --db-path <db> export --threads=1 --file=<cf> <xml-cf>
```

Для каждого эталона создали свежую базу через `CREATEINFOBASE`, выполнили
`/LoadConfigFromFiles` без списка, затем `/DumpCfg`. Время по стене, все
вызовы в таблице вернули код 0.

| Изменение | Путь | Создание, с | Загрузка, с | CF, с | Разбор, с |
| --- | --- | ---: | ---: | ---: | ---: |
| Переименование | Свежая база | 1,52 | 2,83 | 2,24 | 4,49 |
| Переименование | Частично, Конфигуратор | — | 2,73 | 2,91 | 4,47 |
| Переименование | Частично, `ibcmd` | — | 2,28 | 2,32 | 3,95 |
| Удаление | Свежая база | 1,55 | 2,63 | 2,09 | 4,38 |
| Удаление | Частично, Конфигуратор | — | 2,64 | 2,44 | 3,98 |
| Удаление | Частично, `ibcmd` | — | 2,31 | 2,80 | 3,86 |

После переименования старого имени не было в выгрузке. У объекта с новым
именем сохранились UUID и SHA-256 файла BSL. После удаления исчезли описание
и BSL объекта. После разбора каждый частичный CF совпал с соответствующим
эталоном по путям и SHA-256. Сравнили 52 файла для переименования и 50 для
удаления, исключив `ConfigDumpInfo.xml`.

[Предыдущий замер структурных изменений](#частичная-загрузка-структурных-изменений)
показал удаление целого справочника загрузкой одного `Configuration.xml`.
Удаление файла модуля у оставшегося объекта имеет другую границу. На 8.5.4
полная загрузка поверх прежней базы оставляла модуль, а в #526 свежая база
сборки дала CF без него.

## Кавычки в параметре запуска `/C`

Замер 21.10.2026, macOS arm64, тонкий клиент **8.3.27.2214**, отдельная файловая
тестовая ИБ. Задача: [#491](https://github.com/IngvarConsulting/v8-runner-rust/issues/491).
Запуск выполнен публичным `unica.run` с `op: "launch"`, `clientMode: "thin"`,
`waitForExit: true`, `waitTimeoutMs: 45000`, без `/Execute`. До запуска сделан dry-run.
Обработчик `ПриНачалеРаботыСистемы` записывал `ПараметрЗапуска` через
`ЗаписьТекста.Записать`, закрывал файл и вызывал `ЗавершитьРаботуСистемы(Ложь)`.
Файл прочитан как UTF-8 с учётом BOM; сравнивалось полное значение, без trim.

| Значение отдельного argv после `/C` | Полученный `ПараметрЗапуска` | Код выхода |
| --- | --- | --- |
| `Юника "кавычки" пробелы = тест` | `Юника ` | 0 |
| `Юника ""кавычки"" пробелы = тест` | `Юника "кавычки" пробелы = тест` | 0 |

В этих запусках runner передавал typed `c` отдельным аргументом без shell и без
экранирования. Поэтому успешное создание процесса и точный argv не доказывают
точное получение строки приложением: у платформы есть дополнительный разбор
кавычек. Удвоение внутренних кавычек подтвердило точное получение строки в этом
замере. Это факт указанной macOS/8.3.27.2214; Windows и Linux здесь не запускались.
Сохранённая до исправления сборка runner имела SHA-256
`f6cd7726a92169b1525573012c9111a57f68a3dd610234bc3016937d875e0208`.

Граничные пробы той же macOS/8.3.27.2214 выполнены через тот же публичный
маршрут и обработчик. Ниже строки записаны как JSON: `\t` и `\n` обозначают
настоящие табуляцию и перевод строки, кавычки экранированы JSON.

| Отдельный argv после `/C` (JSON) | `ПараметрЗапуска` (JSON) |
| --- | --- |
| `""` (пустой argv) | обработчик не запустился, клиент завершился с кодом 1 |
| `"\"\""` | `""` (создан файл из одного UTF-8 BOM, код выхода 0) |
| `"\"\"\"\""` | `"\""` |
| `"\"\"\"\"\"\""` | `"\"\""` |
| `"\"\"abc"` | `""` |
| `"\"\"\"abc\""` | `"\"abc"` |
| `"\"abc\"\"def\""` | `"abc\"def"` |
| `"\"abc\"\"\""` | `"abc\""` |
| `"\"\"abc def"` | `"\"abc def"` |
| `"\"\"\"abc\tdef\""` | `"\"abc\tdef"` |
| `"\"\"\"abc\ndef\""` | `"\"abc\ndef"` |

Дополнительное обрамление всей строки `Юника ""кавычки"" пробелы = тест`
кавычками дало пустое значение. Тот же результат дали начальные удвоенные
кавычки с последующей табуляцией или переводом строки без внешнего обрамления.
Следовательно, для измеренной платформы ASCII-пробел и остальные пробельные
символы нельзя считать одним условием кодирования. Тесты argv закрепляют
выбор адаптера; наблюдения выше закрепляют фактическое декодирование платформой.
Отсюда кодирование адаптера (правило
`INV.PLATFORM.A-LAUNCH-PARAMETER-REACHES-THE-CLIENT-AS-ONE-VALUE`): кавычки удваиваются,
а значение без ASCII-пробела — пустое, с табуляцией или переводом строки — раннер
обрамляет сам; значение с пробелом обрамляет платформа.

### Повторный замер: табуляция и вклейка ключа

Замер 22.10.2026, macOS arm64, тонкий клиент **8.3.27.2074**, отдельная файловая ИБ
с тем же обработчиком `ПриНачалеРаботыСистемы`. Задача:
[#491](https://github.com/IngvarConsulting/v8-runner-rust/issues/491). Вызов
`v8-runner launch thin --c=<значение> --wait-for-exit --wait-timeout-ms 45000`
без shell, значение — точный argv. Сравнивалась строка целиком.

| Значение `--c` (JSON) | Прежнее кодирование (только пустое и кавычки без пробела) | Текущее |
| --- | --- | --- |
| `"plain\tvalue"` | `"plain"`, код 0 | точно |
| `"a\t/Execute\tevil.epf"` | `"a"`, клиент не завершился до таймаута | точно, код 0 |
| `"x\" /Execute \"evil.epf"`, `"x\"\t/Execute\t\"evil.epf"`, `"/Execute evil.epf"`, `"line\n/Execute evil.epf"` | точно | точно |
| пустое, кавычки по краям и внутри, Unicode, `\t`/`\n` после кавычки, `RunUnitTests=… с пробелами`, `StartFeaturePlayer;VAParams=…`, `runMcp=…;mcpPort=…` (23 значения всего) | — | точно, код 0 |

Табуляция без пробела делит значение: прежнее кодирование отдавало платформе хвост
`/Execute evil.epf` отдельным ключом запуска. Windows и Linux здесь не запускались,
и разбор их клиентом не замерен: для Linux принят разбор как на macOS, для Windows —
разбор клиентом исходной строки с `""`. Тест Windows подтверждает только, что
значение доходит до командной строки без экранирования.

## Файл настроек пользователя у агента

Замер 26.10.2026, macOS arm64, **8.3.27.2074**, файловая база. Задача: Unica #2209.

Конфигуратор в агентском режиме (`DESIGNER /AgentMode`) при первой SSH-сессии — сразу
после первой команды сессии (`options set`), до `common connect-ib` — пишет
`1cv8u.pfl` (157 байт, `{"Universal",{"ClientID",…}}`) в свой текущий каталог. Не в
`/AgentBaseDir` (там только `agentbasedir.json` и `0`) и не только в обычное место
настроек: перенаправленный `HOME` убирает туда остальные `*.pfl`, а копия в текущем
каталоге остаётся. Агент без сессии файла не пишет. Ключа или переменной, которые бы
перенаправили этот файл, не нашли.

Без агента файла в текущем каталоге нет: `CREATEINFOBASE`, пакетный
`DESIGNER /DumpConfigToFiles`, `ibcmd infobase config export` и тонкий клиент
`1cv8c ENTERPRISE`, запущенные из пустого каталога, ничего в нём не оставили.

Отсюда правило `INV.PLATFORM.A-MANAGED-AGENT-RUNS-IN-ITS-OWN-DIRECTORY`: управляемый
агент запускается с текущим каталогом `<workPath>/agent/workdir`. После правки
`pull main --force` через агента из корня проекта оставил корень без `1cv8u.pfl`, файл
лёг в `build/agent/workdir` (`workPath` того проекта — `build`). Windows и 8.5 не замерены.

## Раннер на 8.3.24–8.3.26: граница минимальной версии

Замер 06.11.2026. Windows 11, файловые базы, установки 8.3.24.1819, 8.3.25.1633, 8.3.26.1656 и для
сравнения 8.3.27.2342, 8.5.1.1529. Раннер — `master` на 14300a37 (код раннера с 507ad6ad не менялся).
Какая платформа работала, проверялось по баннеру агента и пути установки. Без явного каталога версии
в `tools.platform.path` раннер при `version` без `strict` берёт новейшую платформу: первый прогон из-за
этого шёл на 8.5 и отброшен.

Стенд: фикстура `tests/fixtures/designer/configuration` написана под 2.20, и 8.3.24 её не читает. Её
объекты привиты к `Configuration.xml` из выгрузки пустой базы той же платформы, загружены и выгружены
обратно: это родные исходники платформы, 49 файлов и `ConfigDumpInfo.xml`. Объект `WebSocketClient` при
этом отброшен, а `TypeReductionMode` у измерения пропущен с замечанием: 8.3.24 их не знает.

**Формат** (`ibcmd config export`, у 8.3.24–8.3.27 и `/DumpConfigToFiles`; пустая база).

| платформа | 8.3.24 | 8.3.25 | 8.3.26 | 8.3.27 | 8.5.1 |
| --- | --- | --- | --- | --- | --- |
| версия | 2.17 | 2.18 | 2.19 | 2.20 | 2.21 |

**Команды раннера на 8.3.24.1819.** На 8.3.25 раннер не запускался, только инструменты напрямую.

| команда | Конфигуратор | агент | `ibcmd` |
| --- | --- | --- | --- |
| `infobase create` | да | (Конфигуратор) | да |
| `push --force`, частичный `push` (метка найдена прямой выгрузкой базы) | да | да | да |
| `push --no-apply`, затем `apply` | да | да | да |
| `reset` (метки в базе больше нет) | да | (Конфигуратор) | да |
| `status --deep` | да | да | да |
| `pull --force`, `pull` без изменений | да | да | да |
| `pull --object` | **отказ, см. ниже** | да | выгрузка по изменившемуся |
| `download`, `--state db` | да | да, `--state db` отказ по матрице | **отказ, см. ниже** |
| `make` | да | (Конфигуратор) | да |
| `extensions create/list/info/activate/delete` | (агент) | да, `create` только с `--synonym`, см. ниже | да |
| `check --thin-client --server` | да | — | — |
| `infobase dump` | да | да | — |
| `infobase restore --replace` | да | **отказ на 8.3.24 и 8.3.26** | — |

Не проверялись: кластер, автономный сервер и его шлюзы, EDT, `upload`, `convert`, `test`, `launch`,
`publish`.

**`infobase-tools restore-ib` у агента — граница 8.3.27.** На 8.3.24.1819 и 8.3.26.1656 агент спрашивает
разрешение, раннер отказывает с кодом 4 за 16,6 с, состояние цели `uncertain`:

```text
agent asked a question the runner does not answer: Для завершения операции необходим перезапуск агента конфигурирования, для подтверждения нажмите ОК.
```

На 8.3.27.2342 та же команда на том же сценарии успешна. Конфигуратор `/RestoreIB` на 8.3.24 успешен.

**Задержка управляемого агента — не запуск, а завершение.** Один и тот же `extensions list`, время всей команды:

| платформа | 8.3.24 | 8.3.26 | 8.3.27 |
| --- | --- | --- | --- |
| время | 46,4 с | 46,4 с | 4,6 с |

Сама работа занимает секунды: частичный `push` на 8.3.24 — 47 с, из них шаг загрузки 1,7 с. `status --deep`
на агенте открывает сессию дважды: 93 с на 8.3.24 и 8.3.26, 9 с на 8.3.27. На 8.5.x в отброшенном прогоне
было около 11 с на сессию.

Причина установлена 06.11.2026: на 8.3.24–8.3.26 агент не выполняет `common shutdown`. Журнал сессии раннера
с отметками времени на том же `extensions list`:

| момент | 8.3.24.1819 | 8.3.27.2342 |
| --- | --- | --- |
| отправлен `common shutdown` | 2,8 с | 2,8 с |
| раннер завершился | 48,7 с | 6,5 с |

Это сроки раннера, а не работа платформы: 30 с на ответ (`SHUTDOWN_GRACE`), затем 15 с на выход процесса
(`ManagedAgent::shutdown`), после чего процесс снимается. Команда при этом уже выполнена, код 0. Подъём агента ни при чём:
порт открыт через 1–3 с на всех версиях.

Те же шаги напрямую, `ssh -T -l '' …` без раннера, база пустая:

| после `common shutdown` | 8.3.24.1819 | 8.3.25.1633 | 8.3.26.1656 | 8.3.27.2342 | 8.5.1.1529 |
| --- | --- | --- | --- | --- | --- |
| ответ команде | нет | нет | нет | нет | нет |
| соединение закрыто агентом | нет, 90 с | нет, 25 с | нет, 25 с | через 3,2 с | через 3,3 с |
| процесс вышел | нет, 90 с | нет, 25 с | нет, 25 с | через 3,5–5,6 с, код 0 | через 3,6 с, код 0 |

«Нет, 90 с» значит, что столько наблюдали, ничего не дождались и процесс сняла проба. На 8.3.24 проверено ещё:

- команды после `common shutdown` остаются без ответа, повторный `common shutdown` не помогает;
- `common disconnect-ib` перед завершением, отсутствие `connect-ib` и отсутствие `--show-prompt=no` ничего не меняют;
- закрытие канала клиентом без `common shutdown` закрывает соединение, но процесс живёт дальше, не менее 25 с (и на 8.3.26).

`/Out` агента пуст. С #558 (08.11.2026) раннер `common shutdown` не отдаёт ни на какой версии — см. раздел
«Закрытие своего агента без `common shutdown` (#558)»; сроки по версиям ниже описывают прежнее поведение.
Штатного завершения на этих версиях не найдено, поэтому раннер только сокращает свои сроки: на 8.3.24–8.3.26
он ждёт по 1 с на ответ и на выход, версия берётся из пути установки. Остальные версии получают прежние 30 и 15 с: выход
8.3.27 на большой базе не замерялся. Linux не замерялся; если там агент завершается штатно, он будет снят раньше. Агент,
занятый брошенной командой (отмена, неразобранный ответ), теперь тоже снимается примерно через 2 с вместо 45; такой случай
вживую не проверялся.

Раннер после правки, `extensions list`, команды подряд. От `common shutdown` до конца команды:

| платформа | 8.3.24.1819 | 8.3.25.1633 | 8.3.26.1656 | 8.3.27.2342 |
| --- | --- | --- | --- | --- |
| до правки, 8.3.24 и 8.3.27 замерены | 45,9 с | — | — | 3,7 с |
| после правки | 2,2 с | 2,3 с | 2,3 с | 3,6 с |

Вся команда на 8.3.24 теперь занимает около 4 с, агент отвечает через 1,1–1,8 с. Первый запуск сразу после сборки раннера и
прогона тестов на этой машине отвечал через 9–26 с на версиях ниже 8.3.27. Причина не в снятии процесса: сразу после снятия и при
чередовании 8.3.24 и 8.3.26 ответ приходит за 1,1 с. Точная причина первого запуска не разбиралась.

Снятие через 2 с не теряет данных на 8.3.24: `push --force` через агента за 4,5 с и следующий частичный `push` за 4,8 с дали
правку в конфигурации базы, что подтвердила прямая выгрузка Конфигуратором. Следующие сессии открывают базу без отказа.

**Ключи `-partial`.** `/DumpConfigToFiles <каталог> -partial -listFile` на 8.3.24–8.3.27 завершается кодом 0
и даёт тот же результат, что без `-partial`. Список — имена объектов: UTF-8 с BOM, без BOM, с LF и с CRLF
читаются одинаково; cp1251 — код 1, «Объект метаданных … не существует в конфигурации». В `/LoadConfigFromFiles
-partial -listFile` список — пути к файлам: имя объекта даёт код 1 «URL … не может быть преобразован в полное имя
объекта метаданных».

**Не зависят от версии: одинаково на 8.3.24 и 8.3.27, Windows.**

| симптом | что известно |
| --- | --- |
| `pull --object` через Конфигуратор: код 4, «Ошибка чтения файла-списка выгружаемых объектов метаданных» | Тот же ключ и тот же список напрямую успешны. Путь в журнале обычный. Такой же текст напрямую даёт путь вида `\\?\…`. Причина в раннере не установлена |
| `download` через `ibcmd`: код 4, `ibcmd config save` не находит `file://\\?\…` | `config_save` передаёт путь как есть, а `dump_cfg` у Конфигуратора убирает префикс (`normalize_windows_verbatim_path`) |
| `extensions create` через агента без `--synonym`: `LanguageNotFound`, «Язык с кодом 'en' не найден» | Раннер всегда слал `ru='…'; en='…'` (`extension_agent.rs`), а в конфигурации языка `en` нет: на чистой базе и на нетронутой фикстуре только `ru`. Исправлено, см. ниже |
| `reset` через Конфигуратор в проекте, где запись о поколении принадлежит агенту: код 0, запись стёрта с предупреждением «could not be read by agent» | Не дефект: так задано решением владельца от 08.10.2026, `spec/rules/cli/reset-discards-the-unapplied.md`. `reset` не открывает сессию агента ради токена (`read_by_record_tool` сразу отвечает «нет ответа» для записи агента), поэтому запись стирается и называется, а следующий `push` грузит набор целиком. Платформа и её версия ни при чём |

**Синоним у `config extensions create`.** Замер 06.11.2026, пустая база, напрямую через агента; на 8.3.24.1819, 8.3.26.1656
и 8.3.27.2342 ответы одинаковы.

| `--synonym` | база с одним `ru` |
| --- | --- |
| нет, пустой, `X`, `='X'` | `CommandFormatError` |
| `ru='X'`, `ru='X'; ` | создано |
| `ru='X'; en='X'`, `en='X'` | `LanguageNotFound`, код `en` |
| `de='X'` | `LanguageNotFound`, код `de` |

После `LanguageNotFound` расширения в базе нет, поэтому повтор безопасен. Узнать языки конфигурации у агента нечем: такой
команды в корпусе нет. Замер 15.09.2026, на который ссылался комментарий в коде («`ru='X'; en='X'` проходит»), в этом файле
не записан, и его базу не восстановить. С нынешним замером он согласуется, только если в той базе было оба языка: эта форма
проходит лишь на такой базе (последняя строка таблицы ниже). Вторая его часть, отказ простому `X`, подтвердилась.

Раннер после правки, `extensions create --name Проба --name-prefix Пр_` без `--synonym`, код 0:

| платформа | языки базы | отказы по языку | синоним расширения в выгрузке |
| --- | --- | --- | --- |
| 8.3.24.1819, 8.3.26.1656, 8.3.27.2342 | `ru` | 1 | `ru` |
| 8.3.27.2342 | `en` | 2 | `en` |
| 8.3.27.2342 | `ru`, `en` | 0 | `ru`, `en` |

### Создание расширения через SSH-шлюз `ibsrv` (#656, #676)

13.11.2026, Windows 11 x64, управляемый `ibsrv` 8.3.27.2342, новые файловые ИБ из
`tests/fixtures/designer/configuration`. В одном варианте `Language.Русский` имел
`LanguageCode=ru`, в другом — `LanguageCode=en`.

- На версии раннера 0.17.1 (`fd41189a`) вызов без синонима, с простым текстом и с
  `en='Not installed'` на базе с `ru` завершался кодом 4. На проводе отказ выглядел как
  `{"message":"Язык с кодом 'en' не найден\n","type":"error"}`. После каждого вызова
  в списке прибавлялась активная запись «Расширение». Три записи сохранились после рестарта.
  Код `RU` тоже отсутствует на базе с `ru`, сравнение чувствительно к регистру.
- В одной SSH-сессии после `common connect-ib` выполнены две команды
  `config dump-config-to-files --dir=<dir> --list-file=<list>`. Список с `Configuration`
  дал `Configuration.xml` с `ChildObjects/Language`, список с `Language.Русский` дал
  `Languages/Русский.xml` с `LanguageCode`. Обе команды завершились ответом
  `{"type":"success"}`. Обычный экспорт без списка дал оба файла и остальное дерево.
  `pull main --object Language:Русский` с провайдером `agent` подтвердил запись списка по SFTP
  на этой версии управляемого шлюза.
- На исправленной сборке `extensions create --name AuditNone --name-prefix Audit` и вызов
  с простым текстом вернули 0 на обеих ИБ. В журнале один `connect-ib`, две выборочные
  выгрузки, одна команда создания с кодом языка из XML. `extensions info` подтвердил
  запрошенные имена. Явный синоним с точкой с запятой и удвоенным апострофом ушёл один раз.
- Два повторных отказа по отсутствующему коду и один отказ по второму коду в явной форме
  вернули 2. Команды создания в журнале нет. Список из четырёх записей, включая заранее
  созданное расширение «Расширение», совпал до вызовов, после них и после `standalone restart`.
  Отмена `CTRL_BREAK` во время первой выгрузки вернула `cancelled` без команды создания,
  инвентарь остался пустым.
- Прямой shell принимает пробелы вокруг `=` и завершающую точку с запятой в явном синониме.
  Сырой символ `"` в аргументе теряется, а экранирование `\"` сохраняет его в XML расширения.
  Обратные косые черты перед обычными буквами сохраняются. Перед двойной кавычкой
  пара черт даёт одну черту, а нечётная последняя черта сохраняет кавычку.
  На исправленной сборке проверены значения с кавычками, обратными косыми чертами
  и текстом, похожим на параметр `--synonym`: выгрузка сохранила весь текст.
  Значение с переводом строки и второй shell-командой получило `invalid_argument`
  до создания. Инвентарь совпал с результатом успешных команд.

## Агент и точка соединения Windows

Замер 06.11.2026 для приёмки исправления выгрузки через агента. Windows 11 без права на символические ссылки (создание ссылки даёт ошибку 1314), файловая база, 8.3.24.1819 и 8.3.27.2342, управляемый агент раннера. Каталог набора выставлен точкой соединения в `workPath/agent/base/<пользователь>/`.

```text
v8-runner --json-message pull main --force
v8-runner --json-message pull main
v8-runner --json-message pull main --object Catalog:<имя>
v8-runner --json-message push main --force
v8-runner --json-message push main
```

На обеих версиях агент читал и писал через точку соединения. После правки базы Конфигуратором `pull main` и `pull main --object` принесли её в файлы проекта, режимы `INCREMENTAL` и `PARTIAL`. При наборе в корне, когда каталог агента лежит внутри выставленного каталога, полная и частичная загрузка прошли, правка оказалась в базе, исходники целы. Снятие точки соединения цель не затрагивает. Кластер, автономный сервер и сетевые каталоги не проверялись.

## Потоки выгрузки `ibcmd` из базы (#481)

Замер 05–07.11.2026. Windows 11 на виртуальном диске, файловая база — частная копия
AccountingKZ (25 327 файлов выгрузки), файлы в кеше ОС, секунды, медианы 2–3 прогонов.

```text
ibcmd infobase --data <data> --db-path <база> config export --user <u> [--threads=N] <каталог>
1cv8 DESIGNER /F <база> /N <u> /DumpConfigToFiles <каталог> [-JobsCount N]
```

| Платформа | `--threads=1` | без ключа | 2 | 4 | 8 | Конфигуратор |
|---|---|---|---|---|---|---|
| 8.3.27.2342 | 137 | 63–66 | 88 | 68 | 67 | 125 |
| 8.5.4 | 145 | 67 | — | — | — | 70 (`-JobsCount` 2 → 85, 4 → 69, 8 → 65) |

Один поток вдвое медленнее умолчания платформы. Десять выгрузок из базы без ключа
на 8.3.27.2342 подряд завершились кодом 0 за ~63 с каждая, деревья совпали между собой
и с выгрузкой Конфигуратора. Разбор пакета той же конфигурации (`export --file`) без ключа
отказал в двух прогонах из трёх, с `--threads=1` прошёл за 118 с — у разбора пакета
один поток остаётся (#476).

8.3.24.1819: две выгрузки без ключа из той же копии завершились кодом 0 за 89–92 с,
деревья совпали с выгрузкой Конфигуратора. Прогон шёл при параллельной сборке `cargo`
соседних сессий, поэтому абсолютные времена завышены.

Приёмка раннера 07.11.2026 на 8.3.27.2342, исполнитель `ibcmd`, выгрузка без `--threads`:

```text
v8-runner --json-message pull main --force
v8-runner --json-message pull main
v8-runner --json-message pull <расширение> --force
v8-runner --json-message pull <расширение>
```

- Полный `pull` КЗ: дерево совпало с выгрузкой Конфигуратора (25 327 из 25 327 файлов).
  При параллельной сборке `cargo` экспорт занял 84,6 с из 128 с операции; остаток —
  публикация с хешем (~30 с) и два `config generation-id` (~10 с).
- Две правки одного модуля в базе Конфигуратором: `pull main` дважды принёс правку
  (`export --sync`), дерево совпало с `/DumpConfigToFiles -update`.
- Расширение на фикстуре `tests/fixtures/designer`: полный `pull` совпал с выгрузкой
  Конфигуратора `-Extension`, после правки модуля расширения в базе `pull` принёс её.

## Хеш набора в несколько потоков (#556)

Замер 07.11.2026, та же копия AccountingKZ (25 327 файлов), 8.3.27.2342, проект с набором
`main` формата Designer, память раннера записана предыдущим `pull`. Windows 11 на виртуальном
диске; параллельно шли сборки `cargo` соседних сессий, поэтому абсолютные времена завышены
одинаково для обеих сборок.

```text
v8-runner --json-message status
```

| Сборка | Первый прогон (холодный кеш) | Три прогона подряд |
|---|---|---|
| последовательный хеш (`master` с #560) | 520 с | 18,6–31,5 с |
| хеш в потоках (до 8) | 104 с | 4,0–4,7 с |

Ответы `status` обеих сборок совпали полностью, кроме `duration_ms`: без правок
`changed_files` 0, после дописанной строки в один общий модуль — 1. Бенч того же SHA-256
на прогретом кеше без нагрузки: 1 поток 12,9 с, 2 — 8,3 с, 4 — 6,8 с, 8 — 4,8 с.

## `push` сразу после `pull` по изменившемуся (#557)

Замер 08.11.2026, та же копия AccountingKZ (25 327 файлов), 8.3.27.2342, исполнитель `ibcmd`,
Windows 11 на виртуальном диске. Перед каждым раундом один общий модуль менялся в базе
Конфигуратором (`/LoadConfigFromFiles -partial` и `/UpdateDBCfg`); после `pull` дерево
коммитилось.

```text
v8-runner --json-message pull main
v8-runner --json-message push main
v8-runner --json-message status
```

| Сборка | `pull` по изменившемуся | `push` сразу после | `status` |
|---|---|---|---|
| `master` (`5652e97b`) | 20,5 с | 29,5 с, загрузка 2 файлов | 4,5 с |
| с записью памяти после выгрузки | 26,4 с | 5,6 с, шаг `skipped` | 4,9 с |

Модуль из базы каждый раз доходил до дерева (`INCREMENTAL`). Сборка с записью памяти
в трёх раундах подряд пропускала загрузку. В трассировке `push` 5,4 с из 5,6 занимает анализ
изменений, вызовов платформы нет. Ранние раунды шли при параллельных сборках `cargo` соседних
сессий (14 процессов) и заняли до 124 с на тот же шаг. Абсолютные времена `pull` от нагрузки
зависят, решение `skipped` — нет.

## Закрытие своего агента без `common shutdown` (#558)

Замер 07–08.11.2026, Windows 11, файловые базы. Раннер после работы отдаёт своему агенту
`common disconnect-ib` (ответ за 40–190 мс), закрывает сессию и снимает процесс; `common shutdown`
не отдаётся. «До» — сборка с `master` (`05d0415c`), где агент получал `common shutdown`; прогоны
«до» и «после» чередовались.

Синтетика: фикстура `tests/fixtures/designer` (на 8.3.24 — тот же общий модуль в собственной
пустой конфигурации версии), исполнитель `agent` у `push`, `pull` и `apply`, по 6 прогонов.

```text
v8-runner --json-message push main
v8-runner --json-message pull main
1cv8 DESIGNER /F <база> /DumpConfigToFiles <каталог>
1cv8 DESIGNER /F <база> /DumpCfg <a.cf>
1cv8 DESIGNER /F <база> /DumpDBCfg <b.cf>
1cv8 DESIGNER /F <база> /GetConfigGenerationID
```

| Платформа | `push` 1 модуля, до → после | `pull` без изменений, до → после |
|---|---|---|
| 8.3.24.1819 | 3,89 → 1,87 с | 3,42 → 1,35 с |
| 8.3.27.2342 | 7,38 → 2,21 с | 6,08 → 1,43 с |
| 8.5.4.2028 | 6,20 → 2,63 с | 5,41 → 1,37 с |

На всех трёх версиях после последнего `push` правка была в конфигурации базы (выгрузка
Конфигуратором), `/DumpCfg` и `/DumpDBCfg` побайтно равны — правка применена; следующая команда
Конфигуратора (`/GetConfigGenerationID`) — код 0 за 0,9–1,8 с; процессов `1cv8` стенда не осталось.
На 8.5.4.2028 `/DumpDBCfg` отдаёт полную конфигурацию (115 КБ); пустой ответ, замеченный ранее,
относится к другой сборке 8.5.4.

Восстановление агентом (8.3.27.2342 и 8.5.4.2028; ниже 8.3.27 агента для `restore` не выбирают):
`infobase dump --output <образ>.dt` и `infobase restore --input <образ>.dt --replace` — код 0 за
1,4–2,0 с, процессов агента не осталось, следующая команда Конфигуратора — код 0, `pull main --force`
агентом — код 0.

AccountingKZ (25 327 файлов), 8.3.27.2342, `pull main` агентом без изменений в базе, пять прогонов
вперемешку: до — 6,95–7,12 с, после — 3,74–3,87 с. В трассировке после: подъём агента 1,7 с,
подключение и поколение 0,6 с, `disconnect-ib` 0,3 с.

Отмена команды срока отпускания не обрывает: агенту отдают `disconnect-ib` с собственным сроком
5 с и затем снимают. Вживую с отменой не проверялось.

## Управляемый стенд: PostgreSQL, кластер и `ibsrv` без службы

Замер 06–07.11.2026 для [#534](https://github.com/IngvarConsulting/v8-runner-rust/issues/534).
Windows 11 Pro в виртуальной машине без вложенной виртуализации, пользователь без прав
администратора. Сборка `PostgreSQL_1C_17.11_64bit_Setup.exe` с
`repo.postgrespro.ru/1c/1c-17/win/`. Пункты 2–6 сняты на 8.3.24.1819 и 8.5.4.2028, таблица
пункта 1 — на всех семи установленных сборках. Раннер — сборка `56b674dc`. В строках ниже `<пароль>` заменяет настоящий
пароль.

### 1. Запуск без установщика

Установщик требует прав администратора. Он собран NSIS без сжатия всего архива, файлы лежат
потоками raw deflate, и каталог `postgres` разворачивается без запуска установщика (468 МБ).
`mchar`, `fulleq`, `fasttrun` на месте.

```text
initdb -D <data> -U postgres -E UTF8 --locale=Russian_Russia -A scram-sha-256 --pwfile=<файл>
pg_ctl -D <data> -l <журнал> start
pg_isready -h 127.0.0.1 -p <порт>
```

- `--locale=Russian_Russia` даёт `datcollate=Russian_Russia.1251`, и платформа принимает такую БД.
  При `--locale=ru-RU` платформа отказывает: «Порядок сортировки не поддерживается базой данных».
- Ожидание `pg_ctl` через `Start-Process -Wait` зависает: оно ждёт всё дерево процессов.
  Готовность проверяется `pg_isready`.
- `ras` 8.3.24 не знает `--monitor-port`.
- Каталог реестра кластера называется `reg_<regport>`.

Код 0 на 8.3.24.1819, 8.3.25.1633, 8.3.26.1656, 8.3.27.2342, 8.5.1.1529, 8.5.4.1878 и
8.5.4.2028, база пустая:

```text
ibcmd infobase create --create-database --data=<каталог> --dbms=PostgreSQL --db-server="127.0.0.1 port=<порт>" --db-name=<имя> --db-user=postgres --db-pwd=<пароль> --locale=ru
ragent /agent /port <p> /regport <p+1> /range <a>:<b> /d <каталог>
ras cluster --port=<r> 127.0.0.1:<p>
rac infobase create --cluster=<uuid> --create-database --name=<имя> --dbms=PostgreSQL --db-server="127.0.0.1 port=<порт>" --db-name=<имя> --db-user=postgres --db-pwd=<пароль> --locale=ru 127.0.0.1:<r>
1cv8 DESIGNER /S 127.0.0.1:<p+1>\<имя> /DumpCfg <файл> /Exit
ibsrv --data=<каталог> --dbms=PostgreSQL --db-server="127.0.0.1 port=<порт>" --db-name=<имя> --db-user=postgres --db-pwd=<пароль> --name=<имя> --http-port=<h> --direct-regport=<d> --direct-range=<a>:<b>
1cv8 DESIGNER /S 127.0.0.1:<d>\<имя> /DumpCfg <файл> /Exit
```

**Порт СУБД в `CREATEINFOBASE`.** Значение `DBSrvr` с портом подходит только в одинарных
кавычках. Замер на 8.5.4.2028, остальные части строки те же:

| `DBSrvr` | код | ответ `/Out` |
| --- | --- | --- |
| `127.0.0.1 port=35432` | 1 | «Неверные или отсутствующие параметры соединения с информационной базой» |
| `"127.0.0.1 port=35432"` | 1 | то же |
| `""127.0.0.1 port=35432""` | 1 | то же |
| `"host=127.0.0.1 port=35432"` | 1 | то же |
| `"127.0.0.1 35432"` | 1 | то же |
| `127.0.0.1:35432` | 1 | «Сервер баз данных не обнаружен», `could not translate host name` |
| `127.0.0.1,35432` | 1 | «Сервер баз данных не обнаружен», порт 5432 |
| `'127.0.0.1 port=35432'` | 0 | «Создание информационной базы … успешно завершено» |

`ibcmd`, `rac` и `ibsrv` принимают `--db-server` без этих кавычек. Раннер передаёт `dbms.server` в
`DBSrvr` как есть и на ответ с кодом 1 советует объявить администратора кластера, хотя
администраторов в нём нет: `rac cluster admin list` пуст. С `server: "'127.0.0.1 port=35432'"`
в конфигурации создание проходит на обеих версиях. `/Out` этой команды содержит строку
соединения с паролем СУБД открытым текстом.

### 2. Полный цикл

Конфигурация — `tests/fixtures/designer/configuration`, расширение `tests` — из
`tests/fixtures/designer/extension` с одним тестовым модулем, YAxUnit 25.12 из
`tools download yaxunit`. Для 8.3.24 версия формата XML понижена до 2.17, режим совместимости —
до `Version8_3_24`, блок `UsedMobileApplicationFunctionalities` взят из выгрузки 8.3.24.

```text
# кластер: ragent и ras подняты, connection: Srvr=127.0.0.1:<p+1>;Ref=<имя>, секция dbms
v8-runner infobase create
v8-runner push --force
v8-runner upload build/tools/YAxUnit-25.12.cfe --extension YAXUNIT
v8-runner extensions --name tests --installed-name YAXUNIT
v8-runner test --no-push yaxunit all

# ibsrv: база создана ibcmd, сервер поднят, connection: Srvr=127.0.0.1:<d>;Ref=<имя>, standalone.gate, exchange: sftp
v8-runner push --force
v8-runner upload build/tools/YAxUnit-25.12.cfe --extension YAXUNIT
v8-runner extensions --name tests --installed-name YAXUNIT
v8-runner extensions list
v8-runner test --no-push yaxunit all
```

| платформа | кластер | `ibsrv` | итог `test` |
| --- | --- | --- | --- |
| 8.3.24.1819 | все шаги, код 0 | все шаги, код 0 | `total=1, passed=1` в обоих режимах |
| 8.5.4.2028 | все шаги, код 0 | все шаги, код 0 | `total=1, passed=1` в обоих режимах |

В кластере `push` исполнял агент, в `ibsrv` — Конфигуратор по прямому шлюзу. `infobase create` на
цели `standalone` по-прежнему отказывает с рецептом, как и задумано сейчас.

**Лицензии.** На машине один файл программной лицензии в `C:\ProgramData\1C\licenses`, ключа
защиты нет. Состав лицензии из файла не прочитан. На этой лицензии Конфигуратор, агент и тонкий клиент
работали в обоих режимах, отказов по составу лицензий, как в замере #184, не было. Какой другой состав
лицензий подходит, замер не показывает.

Если YAxUnit не загружен или расширение в безопасном режиме, клиент не закрывается сам, и `test` ждёт
до истечения `tests.yaxunit.timeouts.total_ms`.

### 3. SSH-шлюз, `server config init` и пароль

- `ibsrv` над базой СУБД с `--enable-ssh-gate --ssh-port=<s> --ssh-host-key=<файл>` (RSA 2048 в PEM):
  порты готовы через 1–4 с, `extensions list` и `extensions --name … --installed-name …` по шлюзу
  отвечают код 0 на обеих версиях.
- `ibcmd server config init` для базы СУБД не обязателен: база создана `ibcmd infobase create
  --data=<каталог> …`, и `ibsrv` над ней прошёл весь цикл. Для файловой базы это не замерено.
- `ibcmd server config init --out=<файл> --dbms=… --db-pwd=<пароль> --name=<имя> --http-port=<h>`
  отвечает код 0 и пишет пароль СУБД в файл **открытым текстом**. Ключи `--data` и `--direct-regport` команда
  не принимает (код 2). `ibsrv --data=<каталог> --config=<файл> --direct-regport=<d> --direct-range=<a>:<b>`
  с этим файлом работает, `/DumpCfg` код 0.
- `ibsrv … -W` читает пароль СУБД из stdin и продолжает работать после закрытия stdin. В командной
  строке процесса пароля нет, `/DumpCfg` код 0 на обеих версиях.

### 4. Остановка

Процессы запущены с собственной скрытой консолью (`CREATE_NEW_CONSOLE`, `SW_HIDE`).

| Действие | `ragent` | `ras` | `ibsrv` |
| --- | --- | --- | --- |
| Ctrl+Break | код 0, 5–8 с, `rmngr` и `rphost` завершились | код 0, 0,2 с | 8.5.4: код 0, 0,8 с; 8.3.24: не реагирует 15 с |
| Ctrl+C | 8.5.4: не реагирует 30 с; 8.3.24 не замерен | 8.5.4: не реагирует 15 с; 8.3.24 не замерен | 8.5.4: не реагирует 30 с; 8.3.24 не замерен |
| `taskkill /PID` без `/F` | код 1, 8.5.4: 0,2–0,4 с, 8.3.24: 10 с; `rmngr` и `rphost` завершились | не замерен: завершался раньше от Ctrl+Break | `0xC000013A`, 0,2 с |
| `taskkill /PID /T /F` | код 1, сразу; `rmngr` и `rphost` завершились | не применялся | применялся только как запасной |
| Завершение только `ragent` | 8.5.4: `rmngr` и `rphost` остаются | — | — |

- Без консоли (`CREATE_NO_WINDOW`) `taskkill /PID` без `/F` отвечает кодом 0, а `ibsrv` продолжает
  работать: посылать закрытие некуда. Успех `taskkill` без `/F` поэтому ничего не доказывает, конец
  процесса надо проверять отдельно.
- `ras` переживает конец `ragent` в любом из этих случаев, после чего `rac cluster list` отвечает
  ошибкой соединения (10054). `ras` надо останавливать отдельно.

### 5. Выживание службы

Родитель запускает службу и завершается. `process_wrap`, которым раннер оборачивает обычные команды,
ставит `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Сборка 8.5.4.2028.

| Родитель | `ragent` | `ras` | `postgres` | `pg_ctl start` |
| --- | --- | --- | --- | --- |
| Вне своего Job | живы с `rmngr`, `rphost` | жив | жив | `postgres` жив |
| Job kill-on-close, флагов нет | снят | снят | снят | снят |
| Job kill-on-close без `BREAKAWAY_OK`, `CREATE_BREAKAWAY_FROM_JOB` | `CreateProcess`: ошибка 5 | ошибка 5 | ошибка 5 | ошибка 5 |
| Job kill-on-close с `BREAKAWAY_OK`, `CREATE_BREAKAWAY_FROM_JOB` | живы с `rmngr`, `rphost` | жив | жив | `postgres` жив |

Сам измерительный процесс был во внешнем Job с `LimitFlags=0`: такой Job службу не снимает. Закрытие внешнего Job
не замерялось.

Служба наследует открытые дескрипторы родителя: `ibsrv`, запущенный с `Start-Process -Redirect…`
из конвейера, держал этот конвейер, и вызывающий процесс не дожидался конца вывода, пока `ibsrv` жив.

### 6. Смена `regport`

База с загруженной конфигурацией и расширениями. Старый кластер остановлен, новый запущен на другом порту.

| Способ | Результат на 8.3.24.1819 и 8.5.4.2028 |
| --- | --- |
| Тот же `/d`, новый `/regport`, ничего не переименовано | Агент стартует, реестр прежний: `reg_<старый>`, UUID кластера прежний, `rac cluster list` показывает `port` старого `regport`, базы на месте. Подключение по новому порту не проверялось |
| Каталог `reg_<старый>` переименован в `reg_<новый>` | Кластер не читается: UUID из нулей, `rac infobase summary list` отказывает. Этот путь не годится |
| Новый пустой `/d`, `rac infobase create` без `--create-database` над той же БД | Код 0. UUID базы новый, UUID кластера новый |

После третьего способа `/GetConfigGenerationID` вернул то же значение, что до переноса
(`9baa0605…` на 8.5.4.2028, `edc9dfd4…` на 8.3.24.1819), SHA-256 результата `/DumpCfg` совпал.
`v8-runner test --no-push yaxunit all` по новому порту — код 0. Перерегистрация работает, данные и
поколение конфигурации она не трогает.

### 7. Перезагрузка

**Настоящая перезагрузка, 08.11.2026, 8.5.4.2028, Windows 11, раннер `f9baa570` (#536).** Два проекта,
у каждого свой управляемый PostgreSQL 17.11, поднятый шагом сервера: `cluster` (agent 43277, `regport` 43278,
ras 46908, рабочий диапазон 43279:43294, PostgreSQL 25958) и `standalone` (34110–34114, PostgreSQL 23005).
Перед перезагрузкой базы созданы, конфигурация загружена `push`. Машина перезагружена, пока всё работало.

- После загрузки ни `postgres`, ни `ragent`, ни `rmngr`, ни `rphost`, ни `ras`, ни `ibsrv` не запущены:
  без служб Windows ничего само не поднимается.
- `cluster status`, `standalone status` и `dbms status` — код 0, «not running», «the recorded process is gone»;
  записи и порты на месте.
- `cluster start` и `standalone start` подняли PostgreSQL своим шагом и сервер на тех же портах, что до
  перезагрузки. Тот же реестр `registry-43278`, база «created». PostgreSQL прошёл восстановление
  (`запись REDO начинается…`, `end-of-recovery`) и принял подключения меньше чем через 1 с.
- `push` после перезагрузки — «no changes» в обоих проектах: данные и поколение конфигурации пережили
  перезагрузку.
- `cluster stop` и `standalone stop` остановили сервер и его PostgreSQL. После этого ни одного процесса из
  списка выше и ни одного слушающего порта из записанных.

Временные каталоги и повторное использование pid после перезагрузки отдельно не проверялись. 8.3.24.1819
перезагрузкой не проверялась; на ней проверен только заменитель ниже.

**Заменитель, 06–07.11.2026.** До настоящей перезагрузки снят её ближайший заменитель: PostgreSQL и
серверы сняты `taskkill /F`, `postmaster.pid` остался на диске, затем всё поднято заново на прежних портах над
прежними данными. PostgreSQL завершил восстановление (`end-of-recovery`) и был готов за 0–1 с. Кластер
готов за 1 с, `ibsrv` — за 1–4 с. `v8-runner test --no-push yaxunit all` — код 0, `total=1, passed=1` на обеих
версиях в обоих режимах.

Заменитель не проверяет очистку временных каталогов, повторное использование pid и настоящую смену
времени запуска.

### Дополнение: адреса, остатки, повторное создание

Снято 07.11.2026 по итогам ревью проекта, на 8.3.24.1819 и 8.5.4.2028.

**Адреса.** `Get-NetTCPConnection -State Listen` у запущенных без ключей адреса процессов:

| Процесс | Адрес |
| --- | --- |
| `ragent`, `rmngr`, `rphost` | `0.0.0.0` и `::` |
| `ras` | `0.0.0.0` |
| `ibsrv`, прямой шлюз и его диапазон | `0.0.0.0` и `::` |
| `ibsrv`, HTTP и SSH-шлюз | `127.0.0.1` |
| PostgreSQL с `listen_addresses='127.0.0.1'` | `127.0.0.1` |

`rac cluster admin list` у нового кластера пуст, и база без пользователей открывается без учётных данных.

**Упавший `ragent`.** После снятия только `ragent`:

- `rmngr` и `rphost` живы и слушают `regport` и порт рабочего процесса, у них остаётся `ParentProcessId` мёртвого процесса;
- `taskkill /PID <мёртвый> /T /F` отвечает кодом 128 и никого не снимает;
- новый `ragent` с теми же портами и `/d` запускается, но `rac cluster list` отвечает ошибкой.

Остатки снимаются только по их собственным pid.

**`ras`.** `taskkill /PID` без `/F` при скрытой консоли: `0xC000013A`, процесс завершился.

**Повторное создание.** `ibcmd infobase create --create-database --data=<новый каталог>` над БД с готовой базой: код -1, «Информационная база с указанным именем или параметрами соединения уже зарегистрирована». Таблицы на месте. `CREATEINFOBASE` с `CrSQLDB=Y` над существующей БД успешен, это записано в разделе о нём выше.

**Перенос порта PostgreSQL.** При зарегистрированной в кластере базе `rac infobase update --db-server="127.0.0.1 port=<новый>"` отвечает кодом 0. Работа базы после этого **не подтверждена**: см. следующий абзац.

**Отказ по лицензии.** С 02:00–02:30 того же дня Конфигуратор в кластере на обеих версиях отвечал кодом 1: «На сервере 1С:Предприятия не найдена лицензия. Не обнаружен ключ защиты программы или полученная программная лицензия!». Отказывал и кластер с прежним реестром, который в 01:32 работал, при новых портах то же. Файл лицензии не менялся, изменён каталог `C:\ProgramData\1C\licenses` (01:18). В это время на машине работал чужой процесс `1cv8` другой сессии. Причина не установлена.

### Дополнение: `ibsrv` над файловой базой

Снято 07.11.2026 для [#495](https://github.com/IngvarConsulting/v8-runner-rust/issues/495), на 8.3.24.1819 и 8.5.4.2028.

```text
ibcmd infobase create ...                  # база в <db-path>, отдельно от каталога данных сервера
ibsrv --data=<каталог> --db-path=<db-path> --name=<имя> --http-port=<h> --direct-regport=<d> --direct-range=<a>:<b> --enable-ssh-gate --ssh-port=<s> --ssh-host-key=<файл>
```

- `ibcmd server config init` не вызывался: `ibsrv` работает над файловой базой без него, код 0 у `push`, `upload`, `extensions` и `test`.
- `--ssh-host-key` принимает ключ ED25519 в формате OpenSSH: `extensions list` по шлюзу код 0, отпечаток закреплён на этом ключе. Раньше замерялся только RSA 2048.

### Linux: видимость `ibsrv` другого пользователя (#780)

18.11.2026, Ubuntu 24.04.4, ядро 6.8.0-149-generic, 1С 8.5.1.1343.
На отдельной файловой базе в закрытом сетевом пространстве запустили:

```text
runuser -u usr1cv8 -- ibsrv --data=<data> --db-path=<base> --name=issue780 --http-address=127.0.0.1 --http-port=28331 --direct-regport=28332 --direct-range=28340:28355
runuser -u victor -- strace -f -e execve,readlink,readlinkat v8-runner --config v8project.yaml --json-message download main --output probe.cf
```

Процесс `ibsrv` с PID 25284 слушал порт 28332. Обычный пользователь видел имя процесса
в `/proc/25284/comm`, чтение `/proc/25284/exe` возвращало `EACCES`. Раннер ответил кодом 2
(`environment_unavailable`) с PID процесса. В трассе отсутствовал `execve` для `ibcmd`,
сервер продолжал работать. Превью завершилось кодом 0, `provider_dispatched: false`.
После остановки сервера та же команда завершилась кодом 0, запустила `ibcmd`
и опубликовала CF размером 4973 байта.

## Общий токен поколения у агента, Конфигуратора и ibcmd (#559)

Замер 08.11.2026. Задача: [#559](https://github.com/IngvarConsulting/v8-runner-rust/issues/559)
(выбор исполнителя по объёму: после полной отправки через `ibcmd` следующую по изменившемуся
грузит агент, и запись поколения одного инструмента сверяется токеном другого). Платформы
8.3.24.1819, 8.3.27.2342 и 8.5.4.2028, файловые базы, основная конфигурация. В каждом
состоянии токен читали все три инструмента одной базы подряд.

```text
# агент (shell агентского режима Конфигуратора); раннер пишет его ответ в
# .build/infobases/origin/generation.json
config generation-id
# Конфигуратор
1cv8 DESIGNER /DisableStartupDialogs /DisableStartupMessages /F <ib> /Out <f> /GetConfigGenerationID
# ibcmd
ibcmd infobase --db-path=<ib> config generation-id
```

Состояния: «как есть» — база после загрузки исходников и применения; «после применённой
правки» — изменённый модуль загружен и применён; «загружено, не применено» — следующая правка
загружена без `/UpdateDBCfg` и `config apply`; «применено снова» — та же правка применена.

| Платформа | как есть | после применённой правки | загружено, не применено | применено снова |
|---|---|---|---|---|
| 8.3.24.1819 | равны у всех трёх | равны у всех трёх | равны у всех трёх | равны у всех трёх |
| 8.3.27.2342 | равны у всех трёх | равны у всех трёх | равны у всех трёх | равны у всех трёх |
| 8.5.4.2028 | равны у всех трёх | равны у всех трёх | равны у всех трёх | равны у всех трёх |

Главное: токен основной конфигурации файловой базы у агента, Конфигуратора и `ibcmd` один и тот
же в каждом состоянии на всех трёх версиях. Поэтому раннер сравнивает
запись поколения основной конфигурации файловой базы, сделанную любым из трёх инструментов, с
токеном, прочитанным любым другим (`INV.USE-CASES.A-GENERATION-TOKEN-IS-COMPARED-WITHIN-ITS-OWN-TOOL`).

Токены расширения здесь не мерились: в разделе о поколении после применения они у
Конфигуратора и `ibcmd` различаются (один читает загруженное, другой применённое), и сравнение
у расширения остаётся внутри своего инструмента. Кластер и автономный сервер не мерились — там
тоже сравнение внутри своего инструмента.

## Кластер раннера: реестр, остатки агента и дампы остановки (#538)

Windows 11 Pro, без прав администратора, 8.5.4.2028 и 8.3.24.1819. Кластер поднят `cluster start` раннера, база в
PostgreSQL_1C 17.11, путь проекта с пробелом. Каталоги замера — `E:\v8-dbms-stand\m538` и `E:\v8-dbms-stand\m538 sp`.

Реестр хранит порт агента и диапазон рабочих процессов первого запуска (8.5.4.2028). Сначала
`ragent /agent /port 31600 /regport 31601 /range 31610:31619 /d <каталог>`, затем тот же каталог `/d` и `/regport 31601`
с `/port 31700 /range 31710:31719`. Во втором запуске `rac server list` по-прежнему отвечает `agent-port 31600`,
`port-range 31610:31619`, хотя `ragent` слушает 31700. В каталоге `/d` лежат `1cv8wsrv.lst` и `reg_31601` с
`1CV8Clst.lst` и `1CV8Clsto.lst`. Хост кластера в ответе `rac cluster list` — имя машины, не `127.0.0.1`.

После `taskkill /PID <ragent> /F` по одному агенту (8.5.4.2028) живут `rmngr` и `rphost`, и `rmngr` поднимает новый
`rphost`. Родитель нового процесса — `rmngr`, а не мёртвый агент. Он держит порт диапазона рабочих процессов. Снятие
`rmngr` и `rphost` по их pid освобождает порты, следующий `cluster start` поднимает кластер на прежнем `regport`, и
`test yaxunit all` проходит.

`taskkill /PID <pid>` без `/F` по процессу со своей скрытой консолью останавливает `ragent`. При этом `ragent`, `rmngr`
и `rphost` пишут в рабочий каталог агента аварийные дампы `<образ>_<версия>_..._<pid>.mdmp` по 34–66 КБ. Так ведут
себя 8.5.4.2028 и 8.3.24.1819.

Цепочка `cluster start → infobase create → push → upload YAxUnit → extensions → test yaxunit all → cluster stop →
cluster start → test → cluster restart → test → cluster stop` проходит на обеих версиях. `CREATEINFOBASE` в этом
кластере получает `DBSrvr='127.0.0.1 port=<порт>'` (#546). После `cluster stop` нет процессов `ragent`, `rmngr`,
`rphost`, `ras` и PostgreSQL. Пароль PostgreSQL не найден в журналах раннера, кластера и `ras`.

Чужой слушатель на `regport` (8.5.4.2028) приводит к отказу `cluster start` с его pid. Затем `cluster start
--new-regport` поднимает реестр на новых портах и регистрирует базу через `rac infobase create` без
`--create-database` над прежней БД. После этого `test yaxunit all` проходит, а прежний каталог реестра удалён.
Перезагрузка машины не проверялась.

## Восстановление сохранённого подключения по снимку RAC (#649)

18.11.2026, Windows, 1С 8.3.27.2342, серверная копия БСП 3.1 в управляемом
кластере раннера с PostgreSQL для 1С 17.11. После `cluster start` выполнили
`agent hold --ttl 600` и завершили его сеанс через
`rac session terminate --cluster=<uuid> --session=<uuid>`. Успешный
`rac session list --cluster=<uuid> --infobase=<uuid>` дал полный список без
сеансов Designer. Затем `pull --force` с `providers.pull: agent` взял тот же
живой агент (`endpoint.live.reused: true`). Сторож переподключился и записал один
повтор `config generation-id`. Команда завершила полную выгрузку за 70,9 с.

Во втором прогоне после завершения сеанса сторожа в той же базе подключили другой
Designer. Список RAC содержал его UUID. `pull --force` вернул прежний
`UnknownError` без переподключения и повтора. Второй Designer продолжил успешно
отвечать на `config generation-id`.

## Процесс агента между командами (#577)

Замер 09.11.2026, 8.3.27.2342, Windows 11, файловые базы: копия AccountingKZ с пользователем
`Администратор` и КА без пользователей (113 тыс. файлов выгрузки). Клиент — paramiko, оболочка без
терминала, `options set --show-prompt=no --output-format=json` в каждой сессии SSH.

```text
1cv8 DESIGNER /F <ib> /AgentMode /AgentPort <p> /AgentListenAddress 127.0.0.1 /AgentSSHHostKeyAuto /AgentBaseDir <dir>
# цикл в одном процессе: сессия SSH → options set → common connect-ib → config generation-id
#                         → common disconnect-ib → закрыть сессию SSH
```

| База | Запуск до первой сессии | Сессия SSH и `options set` | `connect-ib` | `generation-id` | Цикл целиком |
|---|---|---|---|---|---|
| КЗ | 2,7 с | 0,8 с | 0,6 с | 0,05 с | 1,6 с |
| КА | 6,4 с | 2,8–3,0 с | 2,6–2,7 с | 0,26 с | 5,9–6,1 с |

- Процесс выдерживает повторные циклы. После простоя 5–300 с на КЗ и 5–180 с на КА время цикла не
  растёт. Одно переподключение после 30 с простоя на КЗ заняло 9,6 с, но в это же время на машине шли
  чужие тесты; повторные прогоны его не подтвердили.
- На КА, базе без пользователей, первая сессия SSH сразу после запуска уже подключена к базе:
  `common connect-ib` отвечает ошибкой `DesignerAlreadyConnectedToInfoBase`. Последующие сессии
  подключаются явно.
- Агент без подключения к базе её не блокирует. Пакетные `/GetConfigGenerationID`, `/UpdateDBCfg`
  и `/RestoreIB` проходят (rc=0). Пока агент подключён, `/RestoreIB` и `/UpdateDBCfg` отказывают
  (rc=1) с текстом «Ошибка блокировки информационной базы для конфигурирования. Возможно,
  информационная база уже открыта Конфигуратором.». После чужого `/RestoreIB` агент подключается
  снова без ошибок.
- В одной сессии SSH `common disconnect-ib`, затем `common connect-ib` проходит (КЗ, 0,64 с).
- Долгоживущий агент видит изменения, внесённые между командами пакетным Конфигуратором
  (`/LoadConfigFromFiles -partial` и `/UpdateDBCfg`), после переподключения к базе. Это верно и в
  той же сессии SSH, и в новой: `config generation-id` совпадает с пакетным
  `/GetConfigGenerationID`, а `config dump-config-to-files --list-file` выгружает изменённый
  модуль. Пока агент подключён, пакетная загрузка с `/UpdateDBCfg` отказывает (rc=1), и агент
  видит прежнюю конфигурацию.
- Пути `--dir` и `--list-file` агент принимает только относительно своего каталога пользователя
  в `AgentBaseDir`. Абсолютный путь вне него даёт `CommandFormatError` «Directory access violation».
- Лицензия (комьюнити, файловые базы на одной машине): три подключённых агента на разных базах,
  пакетный Конфигуратор на четвёртой и четвёртый агент работают одновременно, отказа нет.
- Цена подключения для следующей команды (разбор #599 на сборке #634, 12.11.2026, КА 8.3.27.2342,
  стенд `scripts/bench`): `connect-ib` живого агента занимал 2,6–2,9 с, а первая частичная
  загрузка двух `.bsl` в только что подключённой сессии — 7,5 с против 1,6 с в сессии, которая
  уже подключена и грузила раньше. Поэтому живой агент остаётся подключённым между командами
  (#644).

## Подключённый агент как замок файловой базы (#644)

Замер 12.11.2026, 8.3.27.2342, Windows 11, пустая файловая база, созданная `CREATEINFOBASE`.
Агент Конфигуратора (`/AgentMode`) подключён к ней (`common connect-ib`) и простаивает. Из других
процессов той же базе отдаётся загрузка `Configuration.xml` с новым комментарием
(`-partial`, список из одного файла):

| Попытка | Итог | Текст |
|---|---|---|
| (а) пакетный Конфигуратор `/LoadConfigFromFiles` | отказ, rc=1, 0,8 с | «Ошибка блокировки информационной базы для конфигурирования. Возможно, информационная база уже открыта Конфигуратором.» |
| (б) то же с `/UpdateDBCfg -Dynamic-` | отказ, rc=1, 0,8 с | тот же |
| (в) `ibcmd infobase config import files --partial` | отказ, rc=−1, 0,4 с | «Ошибка исключительной блокировки информационной базы.» (вывод в cp866, восстановлен по длинам слов) |
| (г) второй агент Конфигуратора на ту же базу | не поднялся: SSH-соединение закрыто при входе (`transport shut down or saw EOF`), до `connect-ib` дело не дошло | — |
| (д) клиент Предприятия `1cv8c ENTERPRISE` | пускает: через 20 с работает, `/Out` пуст | — |

После всех попыток подключённый агент отвечает на `config generation-id`, а выгрузка основной
конфигурации после его отключения показывает прежний пустой комментарий: ни одна чужая загрузка
до базы не дошла. Подключённый агент держит загрузку конфигурации в файловую базу от пакетного
Конфигуратора, `ibcmd` и второго агента, но не сеанс Предприятия. Серверная база не замерялась.

## Подключённый агент после завершения сеанса и перезапуска стенда (#649)

17.11.2026, Windows, 1С 8.3.27.2342, PostgreSQL для 1С 17.11 с `mchar`, серверная
копия БСП 3.1 в отдельном кластере, поднятом раннером `cde7f1b9`. Агент запущен
напрямую с `/AgentMode` и отдельными `/AgentPort`, `/AgentSSHHostKey` и
`/AgentBaseDir`. Клиент Paramiko 4.0.0 открывал SSH без псевдотерминала. В каждом опыте
на свежем подключении выполнили `options set --show-prompt=no --output-format=json`,
`common connect-ib` и контрольный `config generation-id` с токеном. Перед воздействием
`rac session list --cluster=<uuid> --infobase=<uuid>` подтверждал новый UUID сеанса
Конфигуратора. После воздействия исследуемую команду выполняли первой в том же SSH.
На здоровом подключении проверили все три команды. Для загрузки использовали XML из
контрольной выгрузки с `--dir=input`. Каждая измеряемая выгрузка писала в новый каталог.

| Воздействие | `config generation-id` | `config dump-config-to-files --dir=<dir>` | `config load-config-from-files --dir=input` | SSH |
| --- | --- | --- | --- | --- |
| `rac session terminate --cluster=<uuid> --session=<uuid>` | `UnknownError` | `UnknownError` | `UnknownError` | Открыт во всех трёх опытах |
| Перезапуск кластера | `success`, прежний токен | `success` | `success` с предупреждением загрузки | Открыт во всех трёх опытах |
| Перезапуск PostgreSQL | `success`, прежний токен | `success` | `success` с предупреждением загрузки | Открыт во всех трёх опытах |

После завершения сеанса через `rac` его UUID исчезал из списка. Все три команды вернули
по одному массиву с одной записью `type: error`, `error-type: UnknownError`,
`message: "Сеанс работы завершен администратором."`, `body: []`. В том же SSH
`common disconnect-ib` → `common connect-ib` → `config generation-id` возвращали
`success`, чтение поколения снова отдавало токен.

При перезапуске кластера принудительно завершали `ragent`, `rmngr`, `rphost` и `ras` изолированного стенда,
сверяя порты, PID и пути исполняемых файлов. После освобождения портов запускали
`ragent /agent /port <agent> /regport <regport> /range <first>:<last> /d <registry>`
и `ras cluster --port=<ras> 127.0.0.1:<agent>` на закреплённых портах. Ждали успешных
`rac cluster list` и `rac infobase summary list`. У `ragent` менялся PID, у PostgreSQL
оставался прежним. В опытах с СУБД выполняли
`pg_ctl -D <data> -l <log> -m fast -w -t 45 restart` и проверяли `pg_isready`.
PID postmaster менялся, PID `ragent` оставался прежним. При `success` терминальный
пакет не содержал `error-type`. У чтения поколения поля `message` не было, у выгрузок
и загрузок оно содержало пустую строку. Предупреждение в `body` загрузки совпало с
предупреждением здорового контроля. У выгрузок проверили `Configuration.xml`.

На этом стенде штатные попытки `v8-runner cluster restart` не завершили перезапуск.
`v8-runner dbms restart` при работающем кластере вернул `invalid_argument` с требованием
сначала выполнить `cluster stop`. Это соответствует
[`INV.USE-CASES.MANAGED-DBMS-OWNERSHIP`](../../spec/rules/use-cases/managed-dbms-ownership.md).
Строки таблицы фиксируют ответы после прямых перезапусков.

Дополнительная проба завершила здоровый сеанс через
`rac session terminate ... --error-message=probe649-custom`. Следующий `config generation-id`
снова вернул `UnknownError`, а текст начался с `probe649-custom` и содержал подробности
«Сеанс отсутствует или удален» с UUID и местом ошибки. Канал SSH остался открыт.
На здоровом подключении и после этого отказа `infobase-tools debug-info` вернул
`success` с одинаковым телом (`enabled: false`, пустые `protocol` и `server-address`),
а повторный `common connect-ib` вернул `DesignerAlreadyConnectedToInfoBase`.
Эти два пробных вызова не различили состояние подключения. Признак для автоповтора
по машинному ответу в этой серии не найден
([`INV.PLATFORM.PROSE-DEBT-ONLY-SHRINKS`](../../spec/rules/platform/prose-debt-only-shrinks.md)).

### Связь PID агента с UUID серверного сеанса

На том же стенде включили технологический журнал отдельной копии платформы для
Designer и `rphost`. В интервале одного `common connect-ib` клиентский
`SCALL` с `MName=startServerSeance` сопоставили с серверным `CALL` по `CallID`,
`Interface`, `Method` и паре `DstClientID` / `t:clientID`. PID рабочего процесса
из каталога журнала сопоставили с UUID процесса через `rac process list`. По этому UUID
и `SessionID` из серверного вызова нашли UUID текущего сеанса в `rac session list`.

Для агента PID 53388 получились `CallID=11166`, `t:clientID=25` и `SessionID=1`.
После `rac session terminate` его UUID исчез. Агент PID 45104, запущенный при живом
первом процессе, получил `CallID=2024`, `t:clientID=28`, тот же `SessionID=1` и
другой UUID. На прежних SSH-каналах первый агент вернул `UnknownError`, второй
вернул `success` на `config generation-id`. Одновременное подключение двух агентов к ИБ
не подтвердили. Клиентский журнал отдельно не дал `SessionID` ни до отказа, ни сразу
после. Без ограничения интервалом `common connect-ib` совпадения указывали на
`SessionID=2`, а для искомого UUID `rac` возвращал `session-id=1`.

`rac session info --cluster=<cluster-uuid> --session=<session-uuid>` вернул код 0
и запись для живого UUID. Для завершённого UUID, случайного UUID сеанса и
несуществующего UUID кластера Windows вернул одинаковый код `0xFFFFFFFF` и пустой
stdout. Различался текст stderr. Один этот вызов не устанавливает причину отказа
структурно.

## Управляемый агент: ключ, порт и Windows ACL на Linux и Windows (#429)

Замер 07.11.2026, продолжение [#429](https://github.com/IngvarConsulting/v8-runner-rust/issues/429)
после macOS-замера 08.10.2026 и реализации раннего отказа в
[#458](https://github.com/IngvarConsulting/v8-runner-rust/pull/458).
Раннер `0.16.0` собран из `26c755dbbff36170dcfadd452aad1954bb615a41`, без изменения Rust-кода.
Стенды: Ubuntu 24.04.4 LTS, x86_64, kernel 6.8.0-137-generic; Windows Enterprise LTSC 2024,
build 26100, x86_64. На Linux **весь раннер и все прямые вызовы платформы работают под
`sudo`, UID/GID 0 (`root`), с `xvfb-run -a`**. Это не замер непривилегированного пользователя:
его лицензирование не подтверждается. Windows — повышенный процесс пользователя `victor\Виктор`.
Для каждой версии выделена отдельная копия файловой DemoTrd; оригинал не открывался.

**Команды.** `<W>` — отдельный каталог прогона версии, `<ib>` — его копия базы.
`providers.download: agent`, `format: DESIGNER`, набор `main` типа `CONFIGURATION`,
`infobase.connection: File=<ib>`, пользователь `Администратор`, пустой пароль;
`tools.platform.path` указывает точно на каталог измеряемой сборки (на Windows — `bin`).
При свободном порте секции `tools.designer_agent` нет:

```text
v8-runner --config <W>/free.yaml --json-message --log-level debug download main --output <W>/free.cf
sudo xvfb-run -a <runner> --config <W>/free.yaml --json-message --log-level debug download main --output <W>/free.cf
```

Первая строка — Windows, вторая — Linux. Фактическая форма аргументов дочернего процесса,
сверенная по `Win32_Process.CommandLine` / `/proc/<pid>/cmdline`:

```text
<platform>/1cv8[.exe] DESIGNER /IBConnectionString File=<ib> /AgentMode /AgentPort <p> /AgentListenAddress 127.0.0.1 /AgentSSHHostKey <W>/free/agent/host-keys/host-key-<pid>-<uuid> /AgentBaseDir <W>/free/agent/base /Out <W>/free/logs/platform/infobase-export-agent.out.log
```

**Ключ и свободный порт.** Файл имеет заголовок `-----BEGIN OPENSSH PRIVATE KEY-----`,
ED25519 и комментарий `v8-runner managed agent`. Во время выгрузки открытая часть из
OpenSSH-файла сравнена побайтно с `ssh-keyscan -T 2 -t ed25519 -p <p> 127.0.0.1`;
SHA256 вычислен по public-key blob (также сверялся `ssh-keygen -lf <key>`).
Это именно ключ раннера, а не ключ из `ssh-keygen` для отдельного прямого запуска ниже.

| ОС / платформа | Свободный порт | Совпавший отпечаток файла и SSH | `download`, с |
| --- | --- | --- | --- |
| Linux, root / 8.3.27.2342 | 35479 | `SHA256:29Pc2n86vPHqt4dBpGDSnRV+oCDt//nHHaEYMyTATo0` | 125,758 |
| Linux, root / 8.5.1.1343 | 32989 | `SHA256:czgI503f0WNivMgtf4BNCBj0ITz0NNqnkq10z7xjTgA` | 143,518 |
| Windows / 8.3.27.2342 | 7019 | `SHA256:08cQTqXKFMLsj/G+mZBmn4nMc7km3C3EPFMOudPgwJg` | 66,306 |
| Windows / 8.5.1.1529 | 13956 | `SHA256:RAzkUZzQo+n5sjWVRRdRfRmj0jxQJMhqwAzMpxjHmzk` | 74,887 |

На Linux оба файла ключа принадлежат `root:root`, UID/GID 0, mode `0600`; порты входят в
`/proc/sys/net/ipv4/ip_local_port_range` стенда: 32768–60999.
На Windows оба порта входят в фактический динамический диапазон стенда
(`netsh int ipv4 show dynamicport tcp`: начало 1024, 13977 портов).
Все четыре выгрузки завершились `rc=0`, `ok: true`, `provider.selected: agent`,
`endpoint.mode: managed`, `published: true`; размер каждого CF — 922720016 байт.
Одноразовые ключи после успеха удалены.

**Занятый порт.** Python `socket.bind(('127.0.0.1', 0)); listen(10)` держал порт до конца
обоих запусков; слушатель не SSH. В конфиг раннера добавлены только
`tools.designer_agent.port: <p>` и `startup_timeout_ms: 60000`; команда `download` та же.
Отдельный прямой запуск воспроизводил порядок аргументов раннера выше, но с
`/AgentSSHHostKey <W>/direct-key`, `/AgentBaseDir <W>/direct-agent`, `/Out <W>/direct.out`.
Для него `ssh-keygen -q -t ed25519 -N "" -C "v8-runner managed agent" -f <W>/direct-key`
создал OpenSSH-ключ, на Linux с правами `0600`.

| ОС / платформа | Занятый порт | Прямая платформа: rc / время, с | Раннер: rc / время, с |
| --- | --- | --- | --- |
| Linux, root / 8.3.27.2342 | 48173 | 0 / 9,528 | 2 / 11,785 |
| Linux, root / 8.5.1.1343 | 35547 | 0 / 9,973 | 2 / 18,192 |
| Windows / 8.3.27.2342 | 7824 | 0 / 10,313 | 2 / 14,983 |
| Windows / 8.5.1.1529 | 6951 | 0 / 3,832 | 2 / 5,956 |

stdout/stderr прямого агента пусты на обеих ОС. Linux `/Out` обеих версий:
`Фатальная ошибка SSH-сервера: Binding to 127.0.0.1:<p>: Адрес уже используется`;
структурная ошибка bind — `98` (`Address already in use`). Windows `/Out` — UTF-8 BOM, начало:
`Фатальная ошибка SSH-сервера: Binding to 127.0.0.1:<p>:`; русская системная часть
**уже в исходном файле платформы** содержит U+FFFD (8.3: 76 символов), это не ошибка
декодирования раннером. ОС также даёт раннеру структурную ошибку bind `10048` с читаемым
сообщением. JSON раннера: `ok: false`, `error.code: environment_unavailable`,
`port <p> of the managed agent is taken by another process`, текст `/Out`,
`published: false`. Срок 60000 мс не выжидался. Классификация `PortTaken` опирается
на завершившийся до первой сессии процесс и занятость порта после выхода, а не на прозу
или `rc=0` отдельно. Контрольный слушатель оставался привязан, ключи раннера удалены.

**ACL Windows.** `Get-Acl -LiteralPath <key|host-keys|workPath>` снят с живых ключей
обеих версий (дополнительные запуски `download` на занятом порту, до выхода агента).
Владелец файла и каталогов — `BUILTIN\Администраторы`, `AreAccessRulesProtected: false`.
Все ACE файла унаследованы: Administrators и SYSTEM — FullControl, Users —
ReadAndExecute/Synchronize, Authenticated Users — Modify/Synchronize. DACL файла:

```text
D:AI(A;ID;FA;;;BA)(A;ID;FA;;;SY)(A;ID;0x1200a9;;;BU)(A;ID;0x1301bf;;;AU)
```

Непосредственный `host-keys` и `workPath` имеют одинаковую наследуемую DACL:

```text
D:AI(A;OICIID;FA;;;BA)(A;OICIID;FA;;;SY)(A;OICIID;0x1200a9;;;BU)(A;ID;0x1301bf;;;AU)(A;OICIIOID;SDGXGWGR;;;AU)
```

Обе платформы принимают такой ключ; Windows OpenSSH `ssh-keygen -lf` при этом предупреждает
`UNPROTECTED PRIVATE KEY FILE`. Это **не эквивалент `0600`**: доступ зависит от ACL
`workPath`, раннер здесь их не сужает. Проверка не доказывает безопасность общего каталога;
для закрытого ключа нужен каталог с подходящими правами.

Нечитаемый ключ на новых ОС, кластер, автономный сервер, другой SSH-сервер как держатель
порта и запуск Linux без root в этом замере не проверялись.

### Повторный замер /Out на 8.3.24.1819

09.11.2026 проверена 8.3.24.1819 на Windows LTSC 2024 build 26100 и Ubuntu 24.04.4 LTS
x86_64. На Linux платформа и раннер запускались под `sudo` (UID 0) через `xvfb-run -a`.
На каждой ОС использована отдельная пустая файловая база, созданная той же версией
платформы. Для пустых баз имя пользователя и пароль пусты. Раннер собран из
`643d8dad64ffaba16bd232f0f49868ba5803e014`. Команда
`download main` и порядок аргументов `DESIGNER /AgentMode` те же, что в замере выше.
Для прямого запуска и запуска раннером порты отдельно занимал TCP-слушатель на
`127.0.0.1`. Замер отвечает на [замечание к PR #553](https://github.com/IngvarConsulting/v8-runner-rust/pull/553#issuecomment-6703968921).

| ОС | Прямой агент: порт, rc, время | Раннер: порт, rc, время | Размер `/Out` в обоих прогонах | U+FFFD в `/Out` |
| --- | --- | --- | --- | --- |
| Windows | 4810, 0, 1,837 с | 4835, 2, 3,038 с | 328 байт | 76 |
| Linux, root | 55637, 0, 10,108 с | 46179, 2, 7,787 с | 127 байт | 0 |

Все четыре файла `/Out` начинались с `EF BB BF` и целиком прошли строгое декодирование
UTF-8. У прямых запусков stdout и stderr пусты. В Windows символы замены уже присутствуют
в системной части исходного файла после `Binding to 127.0.0.1:<порт>`. В Linux там
читается «Адрес уже используется». На обеих ОС раннер вернул `environment_unavailable`,
назвал порт занятым и процитировал строку `/Out` до срока 60000 мс. Вывод о кодировке
относится к `/Out` при занятом порту агента на этой сборке.

Со свободным портом (4873 на Windows, 42737 на Linux) `ssh-keyscan` вернул тот же
открытый ключ, что содержался в одноразовом OpenSSH-файле раннера. Обе выгрузки вернули
`ok: true`, `published: true` и CF размером 4973 байта. Ключи удалены после успеха и
отказа. Отдельная попытка выгрузки копии DemoTrd под Windows получила отказ
аутентификации пользователя `Администратор`. Успешные выгрузки выше относятся к пустым базам.

## Запуск разового агента для файловой ИБ с пробелом в пути (#846)

01.12.2026, Windows x64, Конфигуратор 8.5.1.1529. На копии БСП 3.2 в
каталоге `Тестовая БСП` с отдельными реквизитами и
`tools.designer_agent.live: false` полный `pull main --force` записал исходное
поколение. После правки одного BSL-файла выполнен обычный push.

```powershell
v8-runner --json-message --config .\v8project.yaml --infobase origin push main
```

На `9e6b64c5` с `File="C:\tmp\v8-issue-846\Тестовая БСП\"` предпросмотр
выбрал агента и частичную загрузку одного файла. Исполнение вернуло код 2
(`environment_unavailable`, `agent_start`). Конфигуратор завершился с кодом 1
и записал «Неопределена информационная база».

Для проверки применения в копии сняли поддержку конфигурации и повторили полный
`pull`. После передачи пути отдельным аргументом `/F` все три формы адреса
в профиле (`File="…\"`, `File="…"`, `/F "…"`) дали код 0, частичную
загрузку одного файла и `applied: true`. Перед каждым вызовом сделана отдельная
правка BSL. Журнал разового агента в каждом случае показал вход, запрос
`config generation-id`, частичную загрузку, `config update-db-cfg` и повторный
запрос поколения. В памяти осталось новое поколение с инструментом `agent`.

## Ключ хоста агента по пути не в ASCII (#582)

Замер 10.11.2026, 8.3.27.2342, Windows 11, файловая база, ключ ED25519 из `ssh-keygen`:

```text
1cv8 DESIGNER /F <ib> /N <user> /AgentMode /AgentPort <p> /AgentListenAddress 127.0.0.1
     /AgentSSHHostKey <файл ключа> /AgentBaseDir <каталог> /Out <файл> /DisableStartupDialogs
```

| Ключ хоста | `AgentBaseDir` | Итог |
|---|---|---|
| путь ASCII | путь ASCII | сервер SSH отвечает |
| путь ASCII | кириллица | сервер SSH отвечает |
| кириллица | путь ASCII | `/Out`: «Фатальная ошибка SSH-сервера: Ошибка установки ключа хоста», процесс выходит с кодом 0 |

Через раннер с исполнителем `agent`: рабочая копия в каталоге «Space Only» (пробел без кириллицы)
работает, в каталоге «Кириллица» — нет, а в «Рабочая папка» отказ тот же. Linux не замерялся.

## Ключ хоста SSH-шлюза `ibsrv` по пути с кириллицей (#584)

Замер 11.11.2026 на Windows 11 24H2. Перед каждым запуском файловую базу DemoTrd
восстанавливали из одной копии `1Cv8.1CD`, а каталог данных сервера создавали заново.
Внутри пары оставляли те же пути к базе и данным, те же порты и те же параметры запуска,
кроме `--ssh-host-key`. Ключ ED25519 в формате OpenSSH сгенерировали один раз
(`ssh-keygen -q -t ed25519 -N "" -f <стенд>\keys\host`), скопировали в
`<стенд>\ключи\host` и сверили SHA-256 двух файлов. Путь к каталогу стенда был в ASCII.

```text
ibsrv --data=<data> --db-path=<ib> --name=probe584
      --http-address=localhost --http-port=<h> --ssh-address=127.0.0.1 --ssh-port=<s>
      --enable-ssh-gate --ssh-host-key=<файл> --disable-direct-gate --schedule-jobs=deny
```

Проверка готовности через SSH (Paramiko 5.1.0) с повторами до 90 с: завершить обмен ключами,
сравнить тип и публичную часть предъявленного ключа с файлом `host.pub` и войти как
`Администратор` с пустым паролем. При успешном входе сервер оставался запущен и успевал вывести
`Stand-alone Server ready.`.

| Версия `ibsrv` | `keys\host` | `ключи\host` |
|---|---|---|
| 8.3.27.2342 | Ожидаемый ключ, вход успешен | Ожидаемый ключ, вход успешен |
| 8.5.1.1529 | Ожидаемый ключ, вход успешен | Ожидаемый ключ, вход успешен |
| 8.5.4.2028 | Ожидаемый ключ, вход успешен | Ожидаемый ключ, вход успешен |

На проверенных сборках `ibsrv` читает `--ssh-host-key` по пути с кириллицей.
Переносить ключ шлюза в каталог с путём в ASCII для этих сборок не требуется.

## Модуль без описания объекта (#599)

Замер на КА 8.3.27, стенд bench, файловая база. Проверка каждого случая: загрузить список,
применить (`config update-db-cfg` у агента), затем `v8-runner pull`; метка правки из `.bsl`
вернулась в исходники, значит база изменилась.

```text
# агент Конфигуратора, каталог обмена на той же машине
config load-config-from-files --dir=<каталог> --update-config-dump-info --partial --list-file=<список>
config update-db-cfg
# ibcmd
ibcmd infobase config import files --data=<d> --db-path=<ib> --base-dir=<dir> --partial CommonModules/<M>/Ext/Module.bsl ...
ibcmd infobase config apply --data=<d> --db-path=<ib> --force
```

Общие модули `ОбщегоНазначения` и `СтроковыеФункцииКлиентСервер`, время загрузки:

| Исполнитель | 2 `.bsl` | 4 файла (2 `.bsl` + 2 `.xml`) |
|---|---|---|
| агент Конфигуратора, сессия уже открыта | 1,6–1,7 с (первая загрузка 7,8 с) | 35,7–42,2 с |
| пакетный Конфигуратор, новый запуск | 14,4–30,4 с | 52,6–69,5 с |
| `ibcmd infobase config import files --partial` | 21,5 с | 58,0 с |

- Строки агента — голый агент (сессия SSH к агенту без раннера), не `push`.
- `--no-check` у агента время не меняет: 1,6 с и 35,7–39,1 с.
- `--update-config-dump-info` стоит около 1,8 с (7,7 против 9,4 с); ключ остаётся. С #646 ключ
  убран: файл версий живёт в памяти раннера, и загрузка его не пишет.
- До правки `push` двух модулей с живым агентом шёл 107–133 с, из них загрузка — 36–42 с.

Другие виды модулей, только `.bsl`, без описаний, голым агентом Конфигуратора через локальный
каталог обмена; все применились, метка вернулась через `pull`:

| Модуль | Загрузка |
|---|---|
| модуль формы справочника `Catalogs/Номенклатура/Forms/ФормаЭлемента/Ext/Form/Module.bsl` и модуль общей формы `CommonForms/АЛКОВыборМасштаба/Ext/Form/Module.bsl` | 7,8 с |
| модуль объекта `Catalogs/Номенклатура/Ext/ObjectModule.bsl` без `Catalogs/Номенклатура.xml` | 12,8 с |

`push` раннера с правилом `INV.USE-CASES.A-CHANGED-MODULE-LOADS-WITHOUT-ITS-DESCRIPTION`
(сборка PR #600, живой агент) пишет `partial_file_count`, равное числу изменённых модулей: по
одному файлу на модуль, партия 1–3 файла. `load-config-from-files` в трёх таких `push` шёл 14,8,
22,8 и 20,4 с (`elapsed_ms` в трассе). Голый агент в тот же вечер грузил 2 `.bsl` за 7,7–7,9 с
против 1,6–1,7 с в первом замере: машина была нагружена. Без описаний загрузка в 2–5 раз
быстрее, чем с ними (36–42 с), но порог 3 с в `push` не подтверждён.
Модули менеджера, набора записей, менеджера значения и команды и агент по SFTP не замерялись.

### Повтор на демо-копии КА 2.6.2.59, 11.11.2026

Windows 11, сборка 26100, Core i5-12600KF, 64 ГБ. Платформа 8.3.27.2074 и раннер
`f5fa8578` (`cargo build --locked`). Файловая копия демо-базы КА 2.6.2.59
(4 070 596 608 байт), вход под `Администратор` с пустым паролем. Исходную базу
платформой не открывали. Раздел первого замера #599 явно называет платформу 8.3.27
и файловую КА. Точный билд, релиз КА и режим редактирования объектов того стенда
отдельно не указаны. В повторе платформа запретила изменение общего модуля.

```text
v8-runner --json-message --log-level debug pull main --force
v8-runner --json-message --log-level debug push main --dry-run
v8-runner --json-message --log-level debug push main
v8-runner --json-message --log-level debug pull main --object CommonModule:ОбщегоНазначения --object CommonModule:СтроковыеФункцииКлиентСервер
```

Для `push` и `pull` выбран `agent`, `live: true`. В два общих модуля добавили
разные комментарии-метки. Превью указало два файла, трасса `push` — `partial_file_count=2`.
Перехваченный список содержал только `CommonModules/ОбщегоНазначения/Ext/Module.bsl`
и `CommonModules/СтроковыеФункцииКлиентСервер/Ext/Module.bsl` (UTF-8 с BOM, разделитель
CRLF). В обоих опытах агент видел всё то же дерево XML через символическую ссылку,
получал тот же список побайтно и те же файлы с метками. Команды в SSH:

```text
options set --show-prompt=no --output-format=json
common connect-ib
config generation-id
config load-config-from-files --dir=build/<run>/00-main --update-config-dump-info --partial --list-file=build/<run>/00-main.list.txt
```

| Исполнитель | Время до ответа на загрузку | Занятость CPU в этот интервал |
|---|---:|---:|
| `push`, прогретый управляемый агент, `reused: true`, `kept: true` | 15,642 с | ≈55% |
| Прямой SSH, первая загрузка после подключения к базе | 8,052 с | ≈54% |
| Прямой SSH, повтор сразу в том же shell | 0,504 с | ≈49% |

Все три ответа — `ConfigFilesError`, платформа запрещает редактирование
`CommonModule.ОбщегоНазначения`. Поэтому `config update-db-cfg` не запускался.
После отказа `push` и после прямых запросов локальные файлы заменяли исходными
и делали объектный `pull`. Оба модуля в выгрузках совпали с исходными побайтно,
меток нет. При прямых запросах
`config generation-id` до, между и после отказов вернул один токен, совпадающий
с исходным поколением копии.

Подключение ко второму SSH-shell того же PID прошло аутентификацию, но агент закрыл
канал на запрос shell, пока shell сторожа оставался открыт. Для прямого сравнения
остановили управляемый агент и подняли отдельный `1cv8 DESIGNER /IBConnectionString
File=<копия> /AgentMode /AgentPort <порт> /AgentListenAddress 127.0.0.1
/AgentSSHHostKey <ключ> /AgentBaseDir <каталог> /Out <лог>` той же версии, на той же
копии и с тем же ключом. Состояние кешей двух процессов не уравнивали.

В `push` анализ исходников занял около 178 с, команда поколения — 0,353 с, а
`elapsed_ms=15642` относится к отдельной команде загрузки от вызова сторожа до ответа.
Прямой отказ воспроизвёл запрет платформы и заметно ускорился в той же SSH-сессии.
Эти замеры не изолируют время IPC сторожа и не объясняют разницу в прежних успешных
загрузках. Машина оставалась занятой. Порог ≤3 с для успешной загрузки через `push`
и цепочка с применением и возвратом меток остаются неподтверждёнными.

### Повтор порога «загрузка ≤ 3 с» стендом `scripts/bench` (#604)

Замер 11.11.2026, КА 8.3.27.2342, стенд bench (`p-new`, файловая база без пользователей,
113 тыс. файлов), раннер — release-сборка `master` `f5fa8578` (SHA-256 бинарника `7607f667…`),
результаты `bench-ka\results\ka-20261111-205051.jsonl`. Модули `ОбщегоНазначения` и
`СтроковыеФункцииКлиентСервер` редактируются: загрузка и обновление проходят. Команда:

```text
python scripts/bench/bench.py run --stand ka --scenario push-common2 --reps 3 --flag-text "<кто меряет>"
# внутри: v8-runner --config p-new/v8project.yaml --json-message --log-level debug push main
```

Все повторы — `partial_file_count=2` (два `Module.bsl` без описаний), метка правки найдена в
базе: пакетный `/DumpConfigToFiles <пустой> -update -configDumpInfoForChanges <файл версий до push>`
выгрузил оба модуля с меткой. Фазы из трассы (`elapsed_ms` ответа агента), живой агент,
три повтора после прогрева:

| Повтор | `push` целиком | `load-config-from-files` | `update-db-cfg` |
|---|---|---|---|
| 1 | 68,4 с | 12,7 с | 40,5 с |
| 2 | 61,3 с | 10,8 с | 38,6 с |
| 3 | 77,6 с | 16,7 с | 49,8 с |

Медиана загрузки — 12,7 с; порог 3 с не держится. Разовые команды (агент снят перед
каждой): загрузка 9,5–11,6 с (в прерванном первом прогоне — до 15,6 с). Голый агент на той же правке в тот же вечер:
`load-config-from-files --partial` двух `.bsl` — 7,8 с (медиана из 3), `update-db-cfg
--dynamic-disable` — 30,5 с. Раннер передаёт ещё `--update-config-dump-info`; остаток
разницы с голым агентом трасса не называет. До загрузки живой `push` тратит 5,8–8,9 с на
разбор изменений и 4,2–4,5 с на открытие сессии и `generation-id`. Машина не была свободной:
параллельно работали другие процессы.

## Ключи динамического обновления у агента (#601)

Платформа 8.3.24.1819, справка агента Конфигуратора `help config`, команда `update-db-cfg`:

- `--dynamic-disable` — «Динамическое обновление запрещено».
- `--dynamic-enable` — «Сначала выполняется попытка динамического обновления, если она завершена
  неудачно, будет запущено фоновое обновление. Значение используется по умолчанию».

Значит, `config update-db-cfg` без ключа сначала пробует динамическое обновление. Раннер
передаёт `--dynamic-disable` (`INV.USE-CASES.A-DB-UPDATE-NEVER-GOES-DYNAMIC`).

## Чужие сеансы файловой базы при обновлении конфигурации БД (#211)

Замер 11.11.2026. Задача [#211](https://github.com/IngvarConsulting/v8-runner-rust/issues/211)
(`push`/`apply --sessions force`). Платформа 8.3.27.2342, повтор ключевых случаев — 8.5.1.1529;
Windows 11, файловая база. 8.3.24.1819 не мерена: базу из фикстуры формата 2.20 она не
открывает («необходима версия платформы не меньше, чем 8.3.27»). POSIX, кластер и автономный
сервер не мерены.

**Стенд.** База из фикстуры `tests/fixtures/designer/configuration` (`ibcmd infobase create
--import --apply --force`). В основную конфигурацию загружено и не применено одно из двух
изменений (`ibcmd config import`): реквизит справочника (нужна реструктуризация) или строка
комментария в общем модуле (без реструктуризации). Каждый случай — на свежей копии. Чужой
сеанс открыт за 10–12 с до вызова: тонкий клиент `1cv8c ENTERPRISE /F <ib>` или
интерактивный `1cv8 DESIGNER /F <ib>`. «Применено» — побайтное равенство `ibcmd config save`
и `config save --db` после закрытия всех сеансов (раздел #412).

```text
1cv8 DESIGNER /F <ib> /DisableStartupDialogs /DisableStartupMessages [/L en] [/UC R211] /Out <f> /UpdateDBCfg -Dynamic- [-SessionTerminate force]
1cv8 DESIGNER /F <ib> [/UC R211] /AgentMode … ; common connect-ib ; config update-db-cfg --dynamic-disable [--session-terminate=force [--session-terminate-message=probe211]]
ibcmd infobase --data <d> --db-path <ib> config apply --force --dynamic=disable [--session-terminate=disable | --session-terminate=force [--session-terminate-message=probe211]]
```

### Тонкий клиент открыт

| исполнитель и ключи | rc / ответ | клиент | применено |
| --- | --- | --- | --- |
| пакетный `/UpdateDBCfg -Dynamic-` | 1, ~1 с | жив | нет |
| пакетный `/UpdateDBCfg -Dynamic- -SessionTerminate force` | **1, ~1 с, тот же текст** | **жив** | **нет** |
| то же в других порядках: `-SessionTerminate force` без `-Dynamic-`, перед ним, с `-Dynamic+` | 1, тот же текст | жив | нет |
| то же под своей блокировкой `1Cv8.cdn` (код `R211`) с `/UC R211`, сразу и через 90 с после записи файла | 1, тот же текст | жив | нет |
| агент `update-db-cfg --dynamic-disable` | `type: error`, **`error-type: InfoBaseExclusiveLockRequired`**, ~0,2 с | жив | нет |
| агент `… --session-terminate=force` (с `--session-terminate-message` и без) | **`type: question`** с тем же текстом и ответами `1` «Отмена», `2` «Повторить»; команда ждёт ответа | жив и через 30 с | нет |
| агент: ответ `2` через 30 с | тот же `question` снова | жив | нет |
| агент: ответ `1` | `type: canceled` | жив | нет |
| `ibcmd config apply --force --dynamic=disable`, и с `--session-terminate=disable` | 255 (`0xFFFFFFFF`), 0,4 с, «Ошибка исключительной блокировки информационной базы.» **без списка сеансов** | жив | нет |
| `ibcmd … --session-terminate=force`, с `--session-terminate-message` и без | 255, тот же текст; без сообщения ввода **не ждёт** | жив | нет |

Изменение без реструктуризации (строка в модуле) отказывает так же; у пакетного
Конфигуратора и агента перед отказом есть строка «Сбор служебной информации...». С
`-Dynamic-` обновление без монопольного доступа не идёт ни при каком изменении.

На 8.5.1.1529 пакетный `/UpdateDBCfg` с `-SessionTerminate force` и без него, агент с
`--session-terminate=force` и без него, `ibcmd … --session-terminate=force` дали те же исходы:
отказ; у агента `InfoBaseExclusiveLockRequired` без ключа и `question` с ключом; клиент жив.

**Ни один исполнитель не завершает чужой сеанс файловой базы**, в том числе под своей
блокировкой начала сеансов. Через прямой шлюз автономного сервера тот же ключ сеанс
завершал (раздел «Пакетный Конфигуратор через прямой шлюз», #179): завершать сеансы умеет
сервер, у файловой базы его нет.

### Интерактивный Конфигуратор открыт

| исполнитель | rc | текст | Конфигуратор |
| --- | --- | --- | --- |
| пакетный `/LoadConfigFromFiles` | 1, 0,8 с | «Ошибка блокировки информационной базы для конфигурирования.» / «Возможно, информационная база уже открыта Конфигуратором.» | жив |
| пакетный `/UpdateDBCfg -Dynamic-` с `-SessionTerminate force` и без | 1 | то же | жив |
| `ibcmd config apply … --session-terminate=force` | 255 | «Ошибка исключительной блокировки информационной базы.» | жив |

Текст о чужом Конфигураторе не называет ни компьютер, ни пользователя, ни сеанс.

### Текст списка сеансов (`/Out` и `message` агента)

Список есть только у пакетного Конфигуратора и агента, у `ibcmd` его нет. Сеанс — строка,
новые сверху. Пользователя в строке нет (база без пользователей), номер сеанса есть.

```text
Обработка структуры базы данных...

Ошибка исключительной блокировки информационной базы.
Активны сеансы:
компьютер: w11p-igor, сеанс: 2, начат: 11.11.2026 в 2:49:42, приложение: Тонкий клиент
компьютер: w11p-igor, сеанс: 1, начат: 11.11.2026 в 2:49:41, приложение: Толстый клиент
```

```text
Process database structure...

Failed to get exclusive lock on infobase.
Existing sessions:
Computer: w11p-igor, session: 2, started: 11/11/2026 at 2:50:00 AM, application: Thin client
Computer: w11p-igor, session: 1, started: 11/11/2026 at 2:49:59 AM, application: 1C:Enterprise
```

Через прямой шлюз 8.3.27.2074 (#179) заголовок другой — «Активные сеансы и соединения:», и в
строке нет номера сеанса: форма текста зависит от вида базы. У агента тот же текст едет в
`message` через `\n`. Названия приложений: «Тонкий клиент» / `Thin client`, «Толстый клиент» /
`1C:Enterprise`.

### Признак «базу держат» на Windows

Проба из Python (`CreateFileW`; `LockFileEx` с `LOCKFILE_FAIL_IMMEDIATELY`):

| кто держит | `1Cv8.1CD`, открыть с `share=0` | `1Cv8.1CD`, `LockFileEx` исключительно: весь файл или байт `0x7FFFFFFFFFFFFFFE` | `1Cv8.cgr`, открыть с `share=READ\|WRITE` |
| --- | --- | --- | --- |
| никто | открывается | свободно | файла нет у свежей копии |
| тонкий клиент | **ошибка 32** (нарушение совместного доступа) | свободно | файла нет |
| интерактивный Конфигуратор | ошибка 32 | свободно | **ошибка 32** |
| после `taskkill /F` держателя | открывается | свободно | открывается |

Признак «есть сеанс» на Windows — отказ открыть `1Cv8.1CD` без совместного доступа, признак
«Конфигуратор» — отказ открыть `1Cv8.cgr` даже с совместным чтением и записью. Байтовых
блокировок, которые на macOS видит `F_GETLK`, проба `LockFileEx` на Windows не видит. Проба с
`share=0` на время открытия сама не пускает в базу других.

### Отказ SSH управляемого агента при занятом Конфигураторе

Windows, файловая ИБ, 1С 8.3.27.2490. В замере [v8-runner #818](https://github.com/IngvarConsulting/v8-runner-rust/pull/818) для [Unica #2902](https://github.com/IngvarConsulting/unica/issues/2902) агент вернул одинаковый отказ SSH с неверным тестовым паролем и с верными реквизитами при открытом Конфигураторе. Во втором случае пакетный `DESIGNER /GetConfigGenerationID` сообщил о блокировке, а чтение `1Cv8.cgr` вернуло Win32 `ERROR_SHARING_VIOLATION` (32).

На кандидате `5f2cc7e` команда `push main` через `agent` при открытом Конфигураторе вернула `infobase_designer_busy` (выход 3) до передачи исходников. С теми же реквизитами после закрытия Конфигуратора правка применилась (выход 0). При свободной базе и неверном пароле сохранился `environment_unavailable/infobase_user` (выход 2). Выгрузка `/DumpDBCfg` подтвердила, что отвергнутая правка в конфигурацию базы не попала.

### `1Cv8.cdn` на Windows

| случай | исход |
| --- | --- |
| раннер пишет файл (`create_new`, UTF-8 с BOM, `{1,<начало>,<конец>,"runner211","R211","",0}`), конец в прошлом | тонкий клиент входит, **платформа файл удаляет** |
| конец через 20 с, клиент до конца | не вошёл, `/Out` — «runner211» |
| после конца, пока никто не входил | файл на месте, прежний |
| после конца входит клиент | входит, файл удалён |
| пакетный `/UC R211 /UpdateDBCfg -Dynamic- -SessionTerminate force` без чужих сеансов | rc=0, применено; **файл не тронут** |
| то же с тонким клиентом, открытым до записи файла | rc=1, отказ со списком; файл не тронут, клиент жив |
| `-SessionTerminate force` и агент с `--session-terminate=force` без своей блокировки | `1Cv8.cdn` после вызова нет: ключи блокировку начала сеансов не ставят |

### Повтор на 8.5.4.2028 (#613)

Замер 11.11.2026, та же постановка: база из фикстуры создана `ibcmd` 8.5.4.2028, загружен
реквизит справочника, тонкий клиент открыт. «Применено» проверено после закрытия клиента.

| исполнитель и ключи | ответ | клиент | применено |
| --- | --- | --- | --- |
| пакетный `/UpdateDBCfg -Dynamic-` | rc=1, 1,5 с, отказ со списком | жив | нет |
| пакетный `… -SessionTerminate force` | rc=1, тот же текст | жив | нет |
| агент `update-db-cfg --dynamic-disable` | `error`, `error-type: InfoBaseExclusiveLockRequired` | жив | нет |
| агент `… --session-terminate=force` | **`question`** «Отмена» / «Повторить» (по умолчанию), как на 8.3.27 | жив | нет |
| `ibcmd … --session-terminate=force --session-terminate-message` | 255, 0,7 с, «Ошибка исключительной блокировки информационной базы.» | жив | нет |

На 8.5.4 после списка сеансов идёт пустая строка и строка «Причина запроса исключительной
блокировки: Обработка таблиц Справочник.Справочник1» — у пакетного Конфигуратора и в `message`
агента.

**На 8.5.4.2028 чужой сеанс файловой базы тоже не завершает ни один исполнитель.**

### Вывод для потребителей

- **У файловой базы завершить чужие сеансы раннер не может.** Ни ключ Конфигуратора, ни ключ
  агента, ни ключ `ibcmd` чужой сеанс файловой базы не завершают — на 8.3.27, 8.5.1 и 8.5.4.2028 (#613), и под
  своей блокировкой начала сеансов. Сеанс заканчивает только он сам.
- **Агент с `--session-terminate=force` не отказывает, а спрашивает** (`type: question`,
  «Отмена» / «Повторить») и ждёт ответа в той же сессии. У файловой базы этот ключ агенту
  передавать нельзя: команда повиснет, или следующая строка уйдёт ответом.
- Структурный признак отказа есть у агента: `error-type: InfoBaseExclusiveLockRequired`. У
  пакетного Конфигуратора (rc=1) и `ibcmd` (rc=255) коды общие с любым отказом; признак даёт
  проба `1Cv8.1CD` (Windows — открытие с `share=0`, macOS — `F_GETLK`).
- Список сеансов — только из текста пакетного Конфигуратора и агента; `ibcmd` его не даёт.
  Пользователя в строке нет, номер сеанса есть; заголовок и форма строки у файловой базы и у
  сервера разные.
- Чужой Конфигуратор виден отказом загрузки «для конфигурирования» и признаком `1Cv8.cgr`;
  ни компьютера, ни пользователя платформа о нём не сообщает.
- `1Cv8.cdn` с концом в прошлом платформа удаляет при входе клиента; свой файл раннера при
  `/UC` она не трогает.
## Пересоздание базы: блокировка файлов, состав каталога, сеансы стенда (#597)

Замер 11.11.2026, Windows 11 Pro (10.0.26300), платформа 8.3.27.2342, PostgreSQL 17.11 для 1С
(`tools.postgres.path`). Задача: [#597](https://github.com/IngvarConsulting/v8-runner-rust/issues/597),
правила `INV.USE-CASES.RECREATE-REFUSES-A-BUSY-BASE-BEFORE-REMOVING`,
`INV.USE-CASES.RECREATE-REMOVES-ONLY-THE-PLATFORM-FILES-OF-THE-BASE`,
`INV.USE-CASES.A-MANAGED-RECREATE-DROPS-ONLY-ITS-OWN-DATABASE`. Одноразовые базы под
`E:\stands\v8-runner\s597`. Пробы — Python (`CreateFileW`, `os.rename`), агент — paramiko без
терминала.

### M1. Кто держит файлы `1Cv8.1CD` и `1Cv8.1CL` файловой базы

Пробы на каждом файле: открыть без разделения доступа (`CreateFileW`, `GENERIC_READ`,
`dwShareMode = 0`), открыть с правом `DELETE`, перенести файл в соседний каталог на том же томе
и вернуть.

| Кто держит базу | `1Cv8.1CD` | `1Cv8.1CL` |
| --- | --- | --- |
| никто | все три пробы проходят | файла нет |
| тонкий клиент `1cv8c ENTERPRISE /F` | все три — ошибка 32 (`ERROR_SHARING_VIOLATION`) | то же |
| интерактивный Конфигуратор `1cv8 DESIGNER /F` | ошибка 32 | ошибка 32 |
| агент `/AgentMode` до `common connect-ib` | пробы проходят | файла нет |
| агент после `common connect-ib` | ошибка 32 | ошибка 32 |
| тот же агент после `common disconnect-ib`, процесс жив | пробы проходят | файла нет |
| `ibsrv --db-path=<ib>` без клиентов | ошибка 32 | ошибка 32 |
| после `taskkill /F` любого из держателей | пробы проходят | пробы проходят |

- **Признак сеанса на Windows — отказ открыть `1Cv8.1CD` без разделения доступа.** Каждый
  держатель открывает файл без `FILE_SHARE_DELETE` и не исключительно, поэтому и перенос файла
  отказывает той же ошибкой 32: перенести `1Cv8.1CD` под открытым сеансом нельзя. Проба ничего
  не меняет и закрывает свой дескриптор сразу.
- Простаивающий агент базу не держит, подключённый держит. Ложной занятости после `kill` нет:
  дескрипторы закрывает ОС. Файлы-спутники после `kill` остаются (`1Cv8.1CL`, `1Cv8.cgr`,
  `1Cv8tmp.*`, `1Cv8snc.1CL`), после штатного `disconnect-ib` часть из них платформа удаляет.

### M2. Полный состав каталога файловой базы

База — фикстура `tests/fixtures/designer/configuration` с серверным общим модулем, которому дан
вызов сервера, и модулем управляемого приложения: при старте клиент разрешает и строит
полнотекстовый индекс (`ПолнотекстовыйПоиск.ОбновитьИндекс`) и выходит.

| После чего | Записи верхнего уровня |
| --- | --- |
| `ibcmd infobase create --import --apply --force` | `1Cv8.1CD`, `1Cv8.cgr.cfl` |
| тонкий клиент с полнотекстовым индексом и журналом регистрации | `1Cv8.1CD`, `1Cv8.1CD.cfl`, `1Cv8.1CL.cfl`, `1Cv8.cgr.cfl`, `1Cv8FTxt/` (индекс: `cfgInfo.dat`, `indexMain.bin`, `vocabularyMain.*`, `files_for_accept/` и др.), `1Cv8Log/` (`1Cv8.lgf`, `<дата>.lgp`), `1Cv8snc.1CD`, `1Cv8snc.1CD.cfl`, `1Cv8snc.1CL.cfl`, `1Cv8tmp.1CD.cfl`, `1Cv8tmp.1CL.cfl` |
| пакетный Конфигуратор `/UpdateDBCfg` | то же |
| интерактивный Конфигуратор и сеанс (M1) | ещё `1Cv8.1CL`, `1Cv8.cgr`, `1Cv8snc.1CL`, `1Cv8tmp.1CD`, `1Cv8tmp.1CL` |
| блокировка начала сеансов | ещё `1Cv8.cdn` (раздел «Удержание файловой базы на время команды») |

Все записи платформы начинаются на `1Cv8`; вложенных каталогов, кроме `1Cv8FTxt` и `1Cv8Log`,
нет. **Создание поверх одних спутников проходит:** из копии базы удалён только `1Cv8.1CD`,
остальное (журнал, индекс, `.cfl`, `1Cv8snc.1CD`) оставлено — `1cv8 CREATEINFOBASE File=…` и
`ibcmd infobase create --db-path=…` дали rc=0, новая база открывается пакетным Конфигуратором
(`/UpdateDBCfg`, rc=0). Старые журнал и полнотекстовый индекс при этом остаются в новой базе.

### M3. Кластер раннера: сеансы, `rac infobase drop`, переименование БД

Кластер и PostgreSQL подняты раннером (`cluster start`, `dbms.managed`), база создана
`infobase create`. `rac` — к `ras` кластера, `psql` — с `-v VERBOSITY=verbose`.

| Состояние | Что сделано | Исход |
| --- | --- | --- |
| база зарегистрирована, клиентов нет | `select count(*) from pg_stat_activity` по БД | 0 подключений |
| то же | `ALTER DATABASE … RENAME` | rc=0: под зарегистрированной базой без сеансов БД переименовывается |
| тонкий клиент `/S <кластер>\<база>` | `rac session list --infobase` | один сеанс: `app-id : 1CV8C`, `host`, `user-name : DefUser`, `started-at` |
| то же | `ALTER DATABASE … RENAME` | rc=1, `ОШИБКА:  55006: база данных "…" занята другими пользователями` (1 подключение) |
| то же | `rac infobase drop` без `--drop-database` | rc=-1 за 0,6 с, «Информационная база имеет непустой список соединений»; регистрация на месте, сеанс в списке |
| после этого отказа, клиент жив | `pg_stat_activity` и `RENAME` | 0 подключений, `RENAME` rc=0: отказ `drop` закрыл подключения к БД, сеанс остался без неё |
| клиент убит `taskkill /F` | `rac session list` | сеанс остаётся в списке: через 28 мин ещё был; снят вручную `rac session terminate` |

- Сеансы кластерной базы видны структурно: `rac session list --infobase=<id>` с полями
  `session`, `app-id`, `host`, `user-name`, `started-at`.
- `rac infobase drop` при сеансе отказывает, но разрывает подключения к БД: проверять сеансы
  надо до него, и его отказ — тоже повод спросить сеансы снова.
- SQLSTATE `55006` печатается и в русском тексте `psql` при `VERBOSITY=verbose` — отказ из-за
  подключений узнаётся по коду, а не по прозе.

### M4. Автономный сервер раннера: переименование БД

`standalone.managed` над `dbms.managed`, база создана `infobase create`, `standalone start`.

| Состояние | Подключений к БД | `ALTER DATABASE … RENAME` |
| --- | --- | --- |
| `ibsrv` работает, клиентов нет | 3 | rc=1, `55006` |
| тонкий клиент через `ibsrv` | 3 | rc=1, `55006` |
| клиент убит, `ibsrv` работает | 3 | rc=1, `55006` |
| `standalone stop` | — | `infobase create --recreate` прошёл (ниже) |

`ibsrv` держит три подключения к своей БД всё время работы: под работающим сервером БД не
переименовать, и раннер под ним базу не создаёт (`INV.USE-CASES.A-BASE-IS-NOT-CREATED-UNDER-ITS-RUNNING-SERVER`).

### Живой прогон раннера (сборка ветки #597)

| Цель | Команда | Исход |
| --- | --- | --- |
| файловая база, открыт тонкий клиент | `infobase create --recreate` | выход 3, `infobase_sessions`, `sessions.list: null`, `lock.state: none`; каталог не тронут |
| та же база, клиент закрыт | `infobase create --recreate` | rc=0 за 3,7 с; удалены 11 записей `1Cv8*`, включая `1Cv8FTxt` и `1Cv8Log`; `notes.txt` на месте |
| кластер раннера, сеанс убитого клиента в `rac` | `infobase create --recreate` и `--dry-run` | выход 3, `infobase_sessions` со списком из `rac`; регистрация и БД не тронуты |
| кластер раннера, сеанс снят | `infobase create --recreate --dry-run`, затем без превью | превью называет регистрацию и БД; прогон rc=0 за 14,8 с: регистрация новая (другой идентификатор), в PostgreSQL одна БД базы, отложенной нет |
| автономный сервер раннера работает | `infobase create --recreate` | отказ до блокировок, `next: standalone stop` |
| автономный сервер остановлен | `infobase create --recreate --dry-run`, затем без превью | превью называет БД; прогон rc=0 за 3,0 с, БД `…_v8r_recreate` удалена, в PostgreSQL одна БД базы |

## Чужие сеансы серверной базы при обновлении конфигурации БД (#613)

Замер 11.11.2026. Задача [#613](https://github.com/IngvarConsulting/v8-runner-rust/issues/613),
правило `INV.CLI.APPLY-SESSIONS-GOVERNS-FOREIGN-SESSIONS`. Windows 11 Pro (10.0.26300), платформа
8.3.27.2342, повтор ключевых случаев — 8.5.1.1529. Стенды раннера над своим PostgreSQL 17.11
(`dbms.managed`): кластер (`cluster.managed`, `cluster start`) и автономный сервер
(`standalone.managed`, `standalone start`), базы созданы `infobase create` из фикстуры
`tests/fixtures/designer/configuration`. Перед каждым случаем в основную конфигурацию загружено
непринятое изменение с реструктуризацией (новый реквизит справочника, `push --no-apply`).
«Применено» — побайтное равенство `ibcmd config save` и `config save --db`. Сеансы кластера —
`rac session list --infobase` (поля `session`, `app-id`, `hibernate`). Агент кластера —
`1cv8 DESIGNER /S <кластер>\<база> /AgentMode`, `common connect-ib`; агент автономного сервера —
SSH-шлюз `ibsrv` (`--enable-ssh-gate`). Тонкий клиент кластера — `1cv8c ENTERPRISE /S`,
автономного сервера — `1cv8c ENTERPRISE /WS http://127.0.0.1:<http-порт>`.

```text
1cv8 DESIGNER /S <сервер>\<база> /DisableStartupDialogs /DisableStartupMessages /Out <f> /UpdateDBCfg -Dynamic- [-SessionTerminate force]
агент: config update-db-cfg --dynamic-disable [--session-terminate=force]
ibcmd infobase --dbms=PostgreSQL --db-server=… --db-name=… --db-user=… --db-pwd=… config apply --force --dynamic=disable (--session-terminate=disable | --session-terminate=force --session-terminate-message=probe613)
```

### Кластер раннера, тонкий клиент открыт (8.3.27 и 8.5.1 одинаково)

| исполнитель и ключи | ответ | сеанс клиента | применено |
| --- | --- | --- | --- |
| пакетный `/UpdateDBCfg -Dynamic-` | rc=1, 3–11 с, «Ошибка исключительной блокировки информационной базы.» со списком | в `rac`, `hibernate: no` | нет |
| пакетный `… -SessionTerminate force` | **rc=0**, 4 с | **завершён** (`rac` пуст), процесс клиента жив | да |
| агент `update-db-cfg --dynamic-disable` | `type: error`, **`error-type: InfoBaseExclusiveLockRequired`**, 0,2–0,3 с | в `rac` | нет |
| агент `… --session-terminate=force` | **`type: success`** (вопроса нет), 1–3 с | **завершён** | да |
| `ibcmd config apply` прямо в БД, `--session-terminate=disable` и `force` | **rc=0**, 3 с: `ibcmd` кластерных сеансов не видит и применяет мимо них | жив, в `rac` | **да** |

- Сеанс пакетного Конфигуратора исчезает из `rac session list` сразу после его выхода: сразу и
  через 2 с в списке только тонкий клиент.
- `/Out` кластера: заголовок «База данных заблокирована:», строка
  `компьютер: w11p-igor, сеанс : 1, начат: 11.11.2026 в 13:00:40, приложение: Тонкий клиент`.
  У агента тот же список в `message` дважды, второй раз после строки «по причине:».
- `ibcmd` в умолчаниях кластера нет; применение им в обход кластера при открытых сеансах —
  факт платформы, не путь раннера.

### Кластер раннера, сеанс убитого клиента (`taskkill /F`)

| случай | `rac` после убийства | пакетный без ключа | агент без ключа | с ключом |
| --- | --- | --- | --- | --- |
| 5 убийств из 6 (8.3.27 — 4, 8.5.1 — 1) | сеанс сразу `hibernate: yes`, держится 30 с и дольше | **rc=0, применено**, спящие сеансы из `rac` пропали | — | — |
| 1 убийство из 6 (8.3.27) | сеанс `hibernate: no` и через 5 мин | rc=1, отказ со списком этого сеанса | `InfoBaseExclusiveLockRequired` | пакетный `-SessionTerminate force` — rc=0 за 15 с, применено, `rac` пуст |

- Спящий сеанс (`hibernate: yes`) обновлению не мешает и в список отказа не попадает: рядом
  со спящим сеансом убитого агента (`Designer`) отказ называл только неспящий сеанс клиента.
- Отчего сеанс убитого клиента не засыпает, не выяснено; такой сеанс мешает, пока его не
  завершит ключ (#597: висел больше 28 мин).
- Агент с `--session-terminate=force` при одних спящих сеансах — `success`, `rac` пуст.

### Автономный сервер раннера (`ibsrv`)

| исполнитель и ключи | 8.3.27 | 8.5.1 |
| --- | --- | --- |
| пакетный через прямой шлюз, без ключа, клиент открыт | rc=1, «Активные сеансы и соединения:», строка `компьютер: …, сеанс начат: …, приложение: Тонкий клиент` | то же |
| пакетный `-SessionTerminate force`, клиент открыт | rc=0, применено, клиент жив | — |
| агент SSH-шлюза без ключа, клиент открыт | строка `type: error` **без `error-type`** с текстом отказа, «Обновление конфигурации базы данных отменено», итог **`type: canceled`** | то же |
| агент SSH-шлюза `--session-terminate=force` | `success`, применено, клиент жив | то же |
| агент SSH-шлюза, ошибка не из-за сеансов (`--extension=nope613`) | итог `type: error`, `error-type: UnknownError`, «Расширение конфигурации не найдено.» | — |
| сеанс убитого клиента, пакетный без ключа | rc=1, отказ со списком (сеанс держится 35 с и дольше) | — |
| он же, пакетный `-SessionTerminate force` | rc=0, применено; следующий пакетный без ключа — rc=0 | — |
| `ibcmd config apply` прямо в БД при открытом клиенте | rc=0, применено в обход `ibsrv` | — |

- Агент SSH-шлюза не видит изменение, загруженное пакетным Конфигуратором через прямой шлюз
  того же `ibsrv`: отвечает «Обновление конфигурации базы данных не требуется», хотя непринятое
  есть. После `standalone restart` видит.
- Средства узнать сеансы автономного сервера, как `rac` у кластера, у раннера нет.

### Автономный сервер: повтор на 8.5.4.2028 и случаи по версиям

Замер 11.11.2026, стенд `standalone.managed` 8.5.4.2028 над своим PostgreSQL. Перед случаем с
агентом шлюза — `standalone restart`, иначе шлюз не видит загруженное (выше).

| версия | случай | итог | `error-type` |
| --- | --- | --- | --- |
| 8.3.27.2342 | пакетный без ключа, клиент открыт | rc=1, «Активные сеансы и соединения:» | — |
| 8.3.27.2342 | агент шлюза без ключа, клиент открыт | строка `error`, итог `canceled` | нет |
| 8.3.27.2342 | агент шлюза, `--extension=nope613` | `error` | `UnknownError` |
| 8.3.27.2342 | агент шлюза, неизвестный ключ `--bogus613` | `error` | `CommandFormatError` |
| 8.5.1.1529 | пакетный без ключа, клиент открыт | rc=1, «Активные сеансы и соединения:» | — |
| 8.5.1.1529 | агент шлюза без ключа, клиент открыт | строка `error`, итог `canceled` | нет |
| 8.5.1.1529 | агент шлюза, `--extension=nope613` | `error` | `UnknownError` |
| 8.5.1.1529 | агент шлюза, `--bogus613` | `error` | `CommandFormatError` |
| 8.5.4.2028 | пакетный без ключа, клиент открыт | rc=1, **«База данных заблокирована:»**, строка `компьютер: …, начат: …, приложение: Тонкий клиент` без номера | — |
| 8.5.4.2028 | агент шлюза без ключа, клиент открыт | строка `error`, «Обновление конфигурации базы данных отменено», итог `canceled` | **нет** |
| 8.5.4.2028 | агент шлюза, `--extension=nope613` | `error`, «Расширение конфигурации не найдено.» | `UnknownError` |
| 8.5.4.2028 | агент шлюза, `--bogus613` | `error`, «Ошибка разбора параметра: --bogus613» | `CommandFormatError` |
| 8.5.4.2028 | агент шлюза, в общем модуле синтаксическая ошибка | `success`, применено: модули при обновлении не проверяются | — |

- На 8.5.4.2028 сеанс убитого клиента пережил `standalone restart` и `stop`/`start`: пакетный
  без ключа называл сеанс «Тонкий клиент» без компьютера с началом в момент вопроса. Снял его
  пакетный `-SessionTerminate force` (rc=0, применено).
- `-SessionTerminate force` и агент шлюза с `--session-terminate=force` на 8.3.27 и 8.5.1
  завершали сеанс и применяли (таблица выше); на 8.5.4 ключ замерен только на висящем сеансе.

### Кто завершает чужой сеанс: версия × цель × исполнитель

Тонкий клиент открыт, ключ завершения передан. «Да» — сеанс завершён и применение прошло.

| версия | цель | пакетный `-SessionTerminate force` | агент `--session-terminate=force` | `ibcmd --session-terminate=force` |
| --- | --- | --- | --- | --- |
| 8.3.27.2342 | файловая (#211) | нет, rc=1 | нет, `question` | нет, 255 |
| 8.5.1.1529 | файловая (#211) | нет, rc=1 | нет, `question` | нет, 255 |
| 8.5.4.2028 | файловая | нет, rc=1 | нет, `question` | нет, 255 |
| 8.3.27.2342 | кластер раннера | да, rc=0 | да, `success` | не завершает; применяет мимо сеансов |
| 8.5.1.1529 | кластер раннера | да, rc=0 | да, `success` | не мерено |
| 8.3.27.2342 | автономный (прямой шлюз / SSH-шлюз) | да, rc=0 | да, `success` | с `force` не мерено; с `disable` применяет мимо сеансов |
| 8.5.1.1529 | автономный | не мерено при клиенте | да, `success` | не мерено |
| 8.5.4.2028 | автономный | да на висящем сеансе, rc=0 | не мерено | не мерено |

Структурная улика отказа без ключа: агент файловой базы и кластера — `error-type:
InfoBaseExclusiveLockRequired` (все три версии файловой, 8.3.27 и 8.5.1 кластера); агент
SSH-шлюза автономного сервера — нет `error-type`, итог `canceled` (8.3.27, 8.5.1, 8.5.4.2028);
пакетный Конфигуратор и `ibcmd` — только общий код возврата.

### Сеансы `ibsrv` раннера: `ibcmd session list --pid`

Замер 11.11.2026, Windows 11, `standalone.managed` над файловой базой (`db-path`) и над своим
PostgreSQL, 8.3.27.2342 и 8.5.4.2028; `ibcmd` той же версии, что `ibsrv`, `--pid=<pid ibsrv из
записи раннера>`. Список опрашивался каждые ~0,1 с, пока шли пакетный Конфигуратор и агент
SSH-шлюза.

| что | файловая 8.3.27 | файловая 8.5.4 | PostgreSQL 8.3.27 | PostgreSQL 8.5.4 |
| --- | --- | --- | --- | --- |
| `session list`, сеансов не было с запуска `ibsrv` | rc=−1, «Идентификация пользователя не выполнена» | то же | rc=0, пусто | rc=0, пусто |
| тонкий клиент открыт | rc=0, 0,1–0,2 с, блок `ключ : значение`: `session` (uuid), `app-id : 1CV8C`, `hibernate : no`, `host` и `user-name` пусты, `client-ip : 127.0.0.1` | то же | то же | то же |
| пока идёт пакетный `/UpdateDBCfg` | его сеанс `app-id : Designer`; после выхода процесса его в списке нет | то же | то же | то же |
| агент шлюза после `common connect-ib` | его сеанс `app-id : Designer`, держится до `disconnect-ib` | то же | то же | то же |
| `session terminate --session=<uuid клиента>` | rc=0, пусто; сеанса в списке нет, процесс клиента жив; пакетный без ключа — rc=0, применено | rc=0; **следующий `/UpdateDBCfg` — rc=1 через 32 с**, «Ошибка определения принадлежности клиентского и серверного процессов одному компьютеру.», и так до перезапуска `ibsrv` | rc=0; пакетный без ключа — rc=0, применено | rc=0; пакетный без ключа — rc=0, применено |
| клиент убит `taskkill /F` | сеанс в списке, `hibernate : no` и через 30 с; `terminate` его снимает | то же | то же | то же |

- Чужой интерактивный Конфигуратор через прямой шлюз виден как `app-id : Designer`. При нём
  агент шлюза не подключается (`common connect-ib` → `DesignerNotConnectedToInfoBase`), а
  пакетный отказывает уже блокировкой конфигурирования: «С этой информационной базой уже работает
  конфигуратор: компьютер: …, начат: …, приложение: Конфигуратор». Поэтому сеанс `Designer` в
  списке после отказа обновления — свой сеанс раннера (агент, ещё подключённый) или уже не
  причина отказа обновления. Убитый Конфигуратор засыпает (`hibernate : yes`).
- На файловой базе 8.5.4.2028 `-SessionTerminate force` при открытом тонком клиенте завершил
  сеанс (список пуст, процесс клиента жив), но само обновление дошло до «Принятие изменений...»
  и упало той же ошибкой «…принадлежности клиентского и серверного процессов одному
  компьютеру.» (rc=1, 32,5 с); то же у следующих запусков до `standalone restart`. Над
  PostgreSQL 8.5.4.2028 и на 8.3.27 этого нет.

### Агент Конфигуратора 8.3.24 и 8.3.26 на кластере раннера

Замер 11.11.2026, кластер раннера 8.3.24.1819 и 8.3.26.1656 над своим PostgreSQL, база создана
`infobase create` (пустая конфигурация); изменение — комментарий корневого объекта, выгруженный
и загруженный той же платформой. Тонкий клиент открыт.

| версия | агент без ключа | `--session-terminate=force` | `--session-terminate-message=…` | пакетный `-SessionTerminate force` | `rac session terminate` |
| --- | --- | --- | --- | --- | --- |
| 8.3.24.1819 | `error`, `InfoBaseExclusiveLockRequired`, список в `message` | **`success`**: сеанс завершён (`rac` пуст), применено | `error`, `CommandFormatError` «Ошибка разбора параметра: --session-terminate-message=…» с печатью справки | rc=0 | rc=0, сеанс снят, после него агент без ключа — `success` |
| 8.3.26.1656 | то же | **`success`**, сеанс завершён, применено | то же, `CommandFormatError` | rc=0 | то же |
| 8.3.27.2342, 8.5.1.1529 | то же | `success`, сеанс завершён (выше) | ключ известен | rc=0 | — |

Ключ завершения у агента кластера работает и до 8.3.27; ключа сообщения до 8.3.27 нет.

### Вывод для потребителей

- **Кластер:** структурная улика есть у агента (`InfoBaseExclusiveLockRequired`) и у `rac`
  (`session list`). Пакетный Конфигуратор улики не даёт (rc=1 общий), но его собственный сеанс
  к моменту вопроса `rac` уже снят. Мешают только неспящие сеансы (`hibernate: no`).
- **Ключ завершения у сервера работает** у пакетного Конфигуратора и агента на 8.3.27 и 8.5.1:
  сеанс клиента и висящий сеанс убитого клиента завершаются, применение проходит. Вопроса
  «Отмена/Повторить», как у файловой базы, на сервере у агента нет.
- **Автономный сервер:** структурной улики нет ни у пакетного Конфигуратора, ни у агента
  SSH-шлюза (8.3.27, 8.5.1, 8.5.4.2028): `error-type` у отказа из-за сеансов нет, итог — `canceled`, тогда как другая ошибка
  приходит итогом `error` с `error-type`. Состояние даёт список сеансов самого `ibsrv` (ниже).
- `ibcmd` с прямым доступом к БД серверной базы сеансы сервера не видит и применяет мимо них.
- `ibcmd session list --pid=<pid ibsrv>` — структурный список сеансов автономного сервера
  раннера (над файловой базой и над PostgreSQL, 8.3.27 и 8.5.4): `app-id`, `hibernate`, uuid.
  Свой сеанс пакетного Конфигуратора к моменту вопроса снят, агент шлюза виден как `Designer`;
  сеанс убитого клиента не засыпает и мешает, пока его не завершат.
- Агент кластера 8.3.24 и 8.3.26 знает `--session-terminate=force` и завершает им сеансы, а
  `--session-terminate-message` не знает (`CommandFormatError`).

## Фазы `status --deep` на файловой КА 2.6.2.59 (#603)

Замер 11.11.2026, Windows 11 10.0.26100, Core i5-12600KF, 64 ГБ, платформа 8.3.27.2342.
Отдельная файловая копия КА 2.6.2.59, исходный размер копии 4 070 588 416 байт,
пользователь `Администратор` с пустым паролем. Один набор `main` формата DESIGNER,
120 013 отслеживаемых файлов, чистое рабочее дерево Git, без fsmonitor и untracked cache.
Память и запись поколения созданы командой `pull --force` через `ibcmd`.

Команда `v8-runner --json-message --log-level debug status --deep`, `live: true`,
исполнители по умолчанию. Время снаружи процесса, в секундах:

| Сборка | Первый вызов | Второй вызов |
| --- | ---: | ---: |
| `upstream/master` `2451c36f` с #607 | 64,922 | 93,324 |
| Исправление #603 | 50,092 | 31,922 |

Обычный `status` на исходной сборке — 36,970 с. В обоих вызовах исправления
анализ исходников через Git занял 15,183 и 8,185 с, подготовка агента — 16,764 и 2,860 с,
`config generation-id` — 0,253 и 0,247 с, завершение сессии — 0,231 и 0,211 с,
чтение расширений через `ibcmd config extension list` — 13,876 и 20,306 с, метка
владельца — 1 и 7 мс. Полных сохранений пакетов на пути агента не было.

На исходной сборке оба вызова открыли сессию у одного сторожа. Команда агента
`config generation-id` заняла 0,373 и 0,302 с, процесс `ibcmd config extension list` —
17,248 и 69,693 с. На исправлении `agent status` показал один PID `1cv8` в двух вызовах,
квитанция — `reused: false` и `reused: true`, в обоих `kept: true`. Данные
`infobases` совпали: `detection.path: git`, `changed_files: 0`, сравнение поколения
`unchanged`, `unapplied: null` с причиной и пустой список расширений.

На той же копии с явным `providers.push: ibcmd` исправленная сборка ответила за 237,773 с.
Анализ исходников — 20,852 с, подготовка исполнителя — 0,077 с, получение поколения —
17,273 с, проверка непринятого — 155,413 с, список расширений — 44,010 с.
Первый `config save` завершился кодом −1 за 155,384 с. Второго сохранения и
побайтной сверки в этом прогоне не было, `unapplied: null` с причиной. Токен совпал
с записью, список расширений успешно прочитан.

Фоновые операции Git на общем хосте и естественный прогрев кэшей ограничивают сравнение.
Это отдельные прогоны. В историческом замере из [#603](https://github.com/IngvarConsulting/v8-runner-rust/issues/603)
было примерно 113 тыс. файлов, другой стенд и сборка до #607. С настройками исполнителей
по умолчанию время 234 с здесь не воспроизвелось.

## Исполнители на одной правке: стенд `scripts/bench` (#604)

Замер 11.11.2026, Windows 11, раннер — release-сборка `master` `f5fa8578` (SHA-256 бинарника
`7607f667…`). Результаты: `bench-ssl321\results\ssl321-20261111-201830.jsonl`,
`bench-ka\results\ka-20261111-205051.jsonl` и `ka-20261111-214822.jsonl`; прогон
`ka-20261111-203013.jsonl` прервал перезапуск сессии, в таблицу он не вошёл. Стенды: БСП 3.2.1.569
на 8.5.1.1529 (база из шаблона cf, поддержка снята, `bench-ssl321`) и КА на 8.3.27.2342
(стенд bench, проект `p-new`, 113 тыс. файлов, база без пользователей). Команда:

```text
python scripts/bench/bench.py run --stand <ssl321|ka> --reps 3 --flag-text "<кто меряет>"
```

Время снаружи процесса, медиана (число повторов), секунды. `runner` — агент снят перед
каждой командой, `runner-live` — живой агент после прогрева; `agent` — голый агент: запуск,
`connect-ib`, команды, снятие; `batch` — один запуск пакетного Конфигуратора; `ibcmd` — два
процесса. Исполнители платформы грузят только `.bsl`. Динамическое обновление запрещено
у всех. Каждый повтор прошёл проверку: метка правки найдена в базе (у `status` — ответ
«изменений нет»).

| Стенд | Сценарий | runner | runner-live | agent | batch | ibcmd |
|---|---|---:|---:|---:|---:|---:|
| БСП | push двух общих модулей | 5,3 (3) | 3,5 (3) | 4,2 (3) | 3,4 (3) | 6,8 (3) |
| БСП | pull одного модуля | 4,2 (3) | 2,7 (3) | 2,8 (3) | 2,1 (3) | — |
| БСП | status без изменений | 0,5 (3) | — | 3,7 (3) | 2,3 (3) | 2,7 (3) |
| БСП | push модулей двух форм | 5,8 (3) | 4,0 (3) | 4,5 (3) | 3,5 (3) | 7,4 (3) |
| БСП | push модуля объекта | 7,6 (3) | 3,7 (3) | 4,2 (3) | 3,3 (3) | 7,4 (3) |
| КА | push двух общих модулей | 64,3 (3) | 68,4 (3) | 47,5 (3) | 42,8 (3) | 53,6 (3) |
| КА | pull одного модуля | 41,3 (3) | 33,2 (3) | 19,9 (3) | 16,1 (3) | — |
| КА | status без изменений | 4,9 (3) | — | 18,3 (3) | 15,3 (3) | 18,6 (3) |
| КА | push модулей двух форм | 65,5 (2) | 61,5 (2) | 46,2 (2) | 48,8 (2) | 56,7 (2) |
| КА | push модуля объекта | 61,4 (2) | 50,7 (2) | 46,1 (2) | 43,0 (2) | 53,2 (2) |

Шаги на КА, медианы: голый агент — запуск 5,7–6,2 с, `connect-ib` 2,6–2,7 с, загрузка двух `.bsl`
7,5–7,8 с, `update-db-cfg --dynamic-disable` 29,3–30,5 с, снятие 0,5–0,9 с; `ibcmd` —
`config import files --partial` 20,5–21,8 с, `config apply --force --dynamic=disable` 32,5–34,9 с.
Машина не была свободной; разброс `update-db-cfg` у раннера на КА — 29,2–49,8 с.

Найдено попутно, на обеих версиях:

- Агент Конфигуратора: `config dump-config-to-files --dir=<нового каталога> --update
  --config-dump-info-for-changes=<файл версий>` выгружает только изменившиеся объекты, как
  пакетный `/DumpConfigToFiles <пустой> -update -configDumpInfoForChanges`: метка правки,
  загруженной в базу, пришла в выгрузку. КА: команда 10,6 с.
- `config dump-config-to-files --dir=<нет каталога> --get-changes=<файл>
  --config-dump-info-for-changes=<файл версий>` без `--update` пишет только список; при
  файле версий, снятом с той же базы, список пустой. КА: 9,2 с. Пути — относительно каталога
  пользователя в `AgentBaseDir`.
- `ibcmd infobase config export status --data=<d> --db-path=<ib> --base=<файл версий>
  --out=<файл>`: тот же пустой список; КА — 18,6 с на процесс.
- Файл версий базы без выгрузки: `/DumpConfigToFiles <каталог> -configDumpInfoOnly`.
  Совпадает ли `ConfigDumpInfo.xml` в исходниках проекта с базой после `push` раннера, не
  проверялось; стенд на него не полагается и снимает файл версий с базы перед каждым сравнением.

## Файл версий вне каталога исходников (#646)

Замер 12.11.2026, Windows 11. Задача [#646](https://github.com/IngvarConsulting/v8-runner-rust/issues/646):
можно ли держать `ConfigDumpInfo.xml` только в копии раннера, выгружать по изменениям в пустой
каталог стадии и не передавать загрузке `--update-config-dump-info`. Код раннера не менялся:
голый агент Конфигуратора (SSH без раннера, `scripts/bench/bare_agent.py`), пакетный Конфигуратор
и `ibcmd`.

### Справка агента

`help config` агента Конфигуратора на 8.3.24.1819, 8.3.27.2342, 8.5.1.1529 и 8.5.4.2028 у
`config dump-config-to-files` называет `--update`, `--get-changes=<path>` и
`--config-dump-info-for-changes=<path>` («Файл версий, используемый для вычисления дельты
изменений»). Аналог `-configDumpInfoForChanges` у агента есть на всех четырёх версиях.
`help config dump-config-to-files` подкоманду не принимает: справка агента — по режиму
(`help config`).

### Малая база: выгрузка по изменениям в каталог с одной описью

Файловая база каждой версии: выгрузка пустой базы этой платформы и три общих модуля
(`Мод1`–`Мод3`; описание из фикстуры с версией формата платформы 2.17, 2.20, 2.21, 2.22), 9
файлов выгрузки вместе с описью. Правка — частичная загрузка `Мод1/Ext/Module.bsl` и
`/UpdateDBCfg -Dynamic-`; удаление — частичная загрузка `Configuration.xml` без `Мод3`. Каждая
выгрузка идёт против описи до правки (`<cdi>`); «опись верна» — набор `name`/`configVersion`
равен описи, снятой с базы `-configDumpInfoOnly`.

```text
1cv8 DESIGNER /F <ib> … /DumpConfigToFiles <каталог с одной описью> -update
1cv8 DESIGNER /F <ib> … /DumpConfigToFiles <нет каталога> -update -configDumpInfoForChanges <cdi>
config dump-config-to-files --dir=<каталог с одной описью> --update                              # агент
config dump-config-to-files --dir=<нет каталога> --update --config-dump-info-for-changes=<cdi>   # агент
ibcmd infobase config export --data=<d> --db-path=<ib> --base=<cdi> <нет каталога>
ibcmd infobase config export --data=<d> --db-path=<ib> --sync <каталог с одной описью>
ibcmd infobase config export status --data=<d> --db-path=<ib> --base=<cdi> --out=<файл>
```

| Случай | Конфигуратор и агент: 4 способа, 4 версии | `ibcmd export --base` / `--sync` |
| --- | --- | --- |
| правка модуля | `rc=0`; ровно файлы изменённого объекта (8.3.24–8.5.1: `Мод1.xml` и `Module.bsl`; 8.5.4: только `Module.bsl`) и новая опись; опись верна | то же; `export status` — те же `modified:` |
| удаление `Мод3` | `rc=0`; полная выгрузка: все 6 файлов и новая опись без `Мод3`; разница двух описей называет `CommonModule.Мод3` и `CommonModule.Мод3.Module` | `rc=-1`, «Требуется экспортировать конфигурацию полностью»; `--sync` оставляет каталог с прежней описью; `export status` — `modified: all` |

Конфигуратор и агент выгружают по изменениям в каталог, где лежит только опись, так же, как по
описи в другом файле: дельта ровно изменённая, опись новая и полная, удаление видно по разнице
двух описей (сама выгрузка тогда полная). У `ibcmd` дельта в пустой каталог — `config export
--base=<копия описи> <каталог>`; когда нужна полная выгрузка, он отказывает (`rc=-1`) вместо неё,
и нужна вторая, полная `config export` в стадию.

### КА: загрузка с ключом и без, выгрузка поверх дерева и в стадию

КА 8.3.27.2342, стенд bench (`p-new`, файловая база без пользователей, 113 тыс. файлов, опись
42 МБ, 95 459 элементов), голый агент: один запуск (5,9 с) и `common connect-ib` (2,6 с), затем
все команды в одной сессии — живой агент. Дерево `src/main` выставлено агенту точкой соединения
`<AgentBaseDir>/0/src`, как у раннера; стадия `st` лежит прямо в каталоге пользователя агента.
Модули — набор `common2` (`ОбщегоНазначения`, `СтроковыеФункцииКлиентСервер`, только `.bsl`), в
каждый добавляется строка-метка. Две серии под флагом замера, 3 и 4 повтора; медиана из 7.

```text
# K — как сейчас: загрузка с ключом, выгрузка поверх дерева
config load-config-from-files --dir=src --partial --list-file=l.txt --update-config-dump-info
config dump-config-to-files --dir=src --update
# N — без ключа: копия описи вне дерева, выгрузка в стадию с одной описью, перенос в дерево
config load-config-from-files --dir=src --partial --list-file=l.txt
config dump-config-to-files --dir=st --update                                  # st: только копия описи
config dump-config-to-files --dir=st2 --update --config-dump-info-for-changes=cdi.xml
config dump-config-to-files --dir=src --update                                 # та же дельта поверх дерева
```

В N обе выгрузки идут по одной и той же прежней описи; какая из них первая после загрузки,
чередовалось по повторам. `config update-db-cfg` в повторах не вызывался (в обоих вариантах он
одинаков, 30–35 с) — один раз при возврате стенда.

| Шаг | Медиана (разброс), с |
| --- | --- |
| загрузка двух `.bsl` с `--update-config-dump-info` | 3,5 (3,3–13,9) |
| загрузка без ключа | 1,7 (1,67–1,80) |
| первая выгрузка после загрузки с ключом, поверх дерева (переписана только опись) | 11,1 (10,9–11,5) |
| первая выгрузка после загрузки без ключа, в стадию (4 файла и опись), 4 повтора | 11,0 (11,0–12,5) |
| первая выгрузка после загрузки без ключа, поверх дерева (4 файла и опись), 3 повтора | 11,1 (11,1–13,8) |
| та же дельта второй выгрузкой: в стадию / поверх дерева | 4,9 / 4,9 |
| та же дельта второй выгрузкой, `--config-dump-info-for-changes` в новый каталог | 4,0 (4,0–4,8) |
| выгрузка без изменений: в стадию / поверх дерева | 4,9 / 4,9 |
| перенос стадии в дерево скриптом Python: 4 файла, разбор двух описей (по 0,41 с), копия описи | 0,9 (0,89–1,15) |

Пара «загрузка + выгрузка» без `update-db-cfg`, по медианам шагов:

| Вариант | Сумма |
| --- | --- |
| с ключом, выгрузка поверх дерева (как сейчас) | 3,5 + 11,1 = 14,6 с |
| без ключа, выгрузка в стадию и перенос | 1,7 + 11,0 + 0,9 = 13,6 с |
| без ключа, выгрузка поверх дерева по прежней описи | 1,7 + 11,1 = 12,8 с |

Проверки в каждом повторе:

- загрузка без ключа не трогает опись в дереве (SHA-256 тот же), с ключом — переписывает;
- в стадии и в `st2` — ровно 4 файла двух загруженных модулей (`.xml` и `Module.bsl`) и опись;
  удалений по разнице описей нет; новые описи стадии, `st2` и дерева равны;
- перенесённые файлы побайтно равны тем, что выгрузка поверх дерева записала в дерево; `git
  status` показывает только два `.bsl` с той меткой, которую загружали;
- после загрузки с ключом выгрузка поверх дерева переписывает только опись (0 объектов), без
  ключа — повторно только загруженные объекты.

Стенд возвращён: исходные модули загружены и применены (`update-db-cfg --dynamic-disable`),
контрольная выгрузка в стадию по описи начала серии дала только эти 4 файла, побайтно равные
дереву; опись в `src/main` возвращена к байтам начала серии, копия раннера в `.build` не
трогалась; `git status` пуст.

### Выводы

- **+1,2 с у выгрузки поверх дерева — не от платформы.** Выгрузка без изменений и та же дельта
  второй выгрузкой стоят поверх дерева в 113 тыс. файлов (через точку соединения) и в пустую
  стадию одинаково: 4,9 и 4,9 с; первая после загрузки — 11,1 и 11,0 с. Разница, видимо, на
  стороне раннера (перечень и наблюдение за записанным вокруг выгрузки, #571): платформенную
  часть стадия не ускоряет.
- **Первая выгрузка после загрузки дороже примерно на 6 с** (11 против 4,9 с) — с ключом и без,
  в дерево и в стадию, при 0 и при 4 выгружаемых файлах. Это цена платформы после изменения
  конфигурации. Сравнивать выгрузки нужно в одном положении относительно загрузки: порядок
  даёт разницу больше любой из сравниваемых.
- **`--update-config-dump-info` стоит 1,8 с** (3,5 против 1,7 с) и следующей выгрузке времени не
  экономит: после него она 11,1 с, без него — 11,0–11,1 с при двух объектах сверх описи.
- **Пара без ключа быстрее на 1,0–1,8 с:** со стадией и переносом — на 1,0 с (перенос скриптом
  0,9 с, почти весь — разбор двух описей по 42 МБ), без стадии, поверх дерева — на 1,8 с.
  Перенос в коде раннера, который описи и так разбирает (выгрузка по SFTP), может стоить меньше;
  не мерено.
- Опись вне дерева и стадия дают то же, что выгрузка поверх дерева: те же файлы и ту же новую
  опись. Выигрыш варианта со стадией — только от отказа от ключа; сама стадия по времени
  нейтральна или чуть дороже из-за переноса.
- Решение о переходе — за владельцем (#646). Не мерены: удаление объекта на КА (полная выгрузка
  в стадию и публикация дерева), пара с `update-db-cfg`, `ibcmd` на КА, перенос кодом раннера.

## Свежий файл версий после крупной загрузки (#646)

Замер 12.11.2026, Windows 11, КА 8.3.27.2342, стенд bench (`p-new`, файловая база без
пользователей, 113 тыс. файлов, опись 42 МБ), живой агент раннера. Вопрос: когда после `push`
по изменившемуся выгоднее сразу получить свежий файл версий, чем дать следующему `pull`
выгрузить загруженное заново.

Способы получить опись:

- ключ обновления описи у загрузки (`--update-config-dump-info`, `-updateConfigDumpInfo`) стоил
  загрузке двух модулей 1,8 с (раздел «Файл версий вне каталога исходников (#646)») и пишет опись
  в каталог загрузки, то есть в каталог исходников, — для описи только в памяти раннера не годится;
- отдельная выгрузка одной описи в каталог раннера: агент — `config dump-config-to-files
  --dir=<каталог> --config-dump-info-only`, Конфигуратор — `/DumpConfigToFiles <каталог>
  -configDumpInfoOnly`, `ibcmd` — `config export info --out=<каталог>`; поколение читается
  после неё ещё раз. У агента это 1,6–1,7 с в составе `push`.

Сценарий `scripts/bench`: `pair-common<N>` — `push --no-apply` N общих модулей (только `.bsl`) и
следующий `pull`; две сборки раннера одного коммита, различающиеся только порогом: «никогда» —
опись после `push` не запрашивается, «всегда» — запрашивается после любой загрузки. Медиана из 3
после прогрева:

| N модулей | никогда: пара / push / pull | всегда: пара / push / pull |
| --- | --- | --- |
| 2 | 15,9 / 11,6 / 4,2 с | 15,8 / 13,2 / 2,5 с |
| 30 | 15,3 / 11,7 / 3,6 с | 15,9 / 13,4 / 2,6 с |
| 300 | 18,3 / 14,1 / 3,7 с | 18,1 / 15,7 / 2,5 с |

```text
python scripts/bench/bench.py run --stand ka --scenario pair-common<N> --reps 3 --flag-text "<кто>" --runner <v8-runner.exe>
```

Во всех прогонах `git status` после пары чист, метки в модулях. Выводы:

- Запрос описи стоит отправке 1,6–1,7 с; после него `pull` пропускает выгрузку по неизменному
  поколению (2,5 с). Без запроса `pull` выгружает загруженное, но до 300 модулей это лишь на
  1,1–1,7 с дороже: выгрузка по изменениям почти не зависит от числа модулей. Пара в обоих
  вариантах одна и та же в пределах разброса.
- Выгрузка всего дерева КА идёт около 5 мс на файл (полная перезапись `-update`, 601 с на
  113 219 файлов, раздел о `FullDump`): тысяча загруженных файлов — не меньше 5 с выгрузки против
  1,6 с запроса. Порог раннера — 1000 загруженных файлов; полная загрузка меняет версии всех
  объектов, и после неё опись запрашивается всегда.

### Описания объектов и удаление объекта

Тот же стенд — на его копии (описание стенда `ka` с путями копии), КА 8.3.27.2342, живой агент раннера, те же две сборки
«никогда» и «всегда». Сценарий `pair-objects<N>` — `push --no-apply` N описаний объектов
(`.xml` справочников, документов, форм и макетов; метка в комментарии) и следующий `pull`.
Прогон 0 — прогрев, медиана прогонов 1–3:

| N описаний | никогда: пара / push / pull | всегда: пара / push / pull |
| --- | --- | --- |
| 100 | 64,1 / 61,8 / 2,26 с | 69,5 / 68,0 / 1,46 с |
| 300 | 94,8 / 92,5 / 2,28 с | 101,0 / 99,5 / 1,50 с |

Ряд 30 описаний в вывод не входит. У сборки «никогда» он шёл первым после опыта с удалением, и
его прогон 0 вместо обычной пары выгрузил дерево полностью (`pull` 208,9 с, `mode: FULL`),
оставил изменённый файл и не прошёл сверку меток; push прогона 1 (68,1 с) ещё выше прогонов 2–3
(62,1 и 62,6 с). У «всегда» push ряда 30 (58,2 с) ниже, чем у «никогда», хотя запрос описи
только добавляет время: «никогда» в этом ряду измерена не в том же положении.

```text
python scripts/bench/bench.py run --stand ka --scenario pair-objects30 --scenario pair-objects100 --scenario pair-objects300 --reps 3 --flag-text "<кто>" --runner <v8-runner.exe>
```

Удаление общего модуля (`CommonModules/<имя>` и строка в `Configuration.xml`, `push main
--no-apply`, затем `pull main`), по одному прогону на сборку:

| Сборка, модуль | push | следующий pull |
| --- | --- | --- |
| «никогда», `GoogleПереводчик` | 1750,6 с | 199,2 с, `FULL`: в памяти раннера не оказалось копии описи; изменённый файл подсистемы |
| текущая (свежая опись после удаления), `ZipАрхивы` | 1805,1 с | 1,6 с: поколение не менялось, выгрузки нет; дерево чистое |

Выводы:

- Запрос описи после описаний объектов стоит отправке 6–7 с (100 и 300 описаний), после модулей
  — 1,6–1,7 с. Без запроса `pull` после 100 и 300 описаний дороже лишь на 0,8 с. До 300
  описаний запрос не окупается, как и у модулей. Обратная выгрузка тысячи описаний (около 5 с
  по скорости полной) сравнима с запросом; порог 1000 файлов один для модулей и описаний.
- После удаления объекта со свежей описью `pull` пропускает выгрузку. Полную выгрузку после
  удаления по прежней описи показывает малая база (раздел «Файл версий вне каталога исходников
  (#646)»); прогон «никогда» на КА этого не доказывает: полным его сделало отсутствие копии,
  причина которого в прогоне не выяснена.
- Частичная загрузка удаления на КА (список с корневым `Configuration.xml`) идёт около 30 минут.

## Список расширений у агента и у `ibcmd` на 8.3.24, 8.3.27, 8.5.1 (#631)

Замер 12.11.2026, Windows 11, 8.3.24.1819, 8.3.27.2342 и 8.5.1.1529. На каждой платформе
своя новая пустая файловая база без пользователей (`CREATEINFOBASE`). В ней `ibcmd` создал два
расширения: `Проба1` (префикс `П1_`) и `Проба2` (префикс `П2_`, назначение `patch`). У
`Проба2` выключены активность, безопасный режим и защита от опасных действий. Агент —
голый, без раннера (`scripts/bench/bare_agent.py`): SSH-оболочка без терминала,
`options set --show-prompt=no --output-format=json`.

```text
1cv8 CREATEINFOBASE File=<ib>
ibcmd infobase config extension create --db-path=<ib> --name=Проба1 --name-prefix=П1_
ibcmd infobase config extension create --db-path=<ib> --name=Проба2 --name-prefix=П2_ --purpose=patch
ibcmd infobase config extension update --db-path=<ib> --name=Проба2 --active=no --safe-mode=no --unsafe-action-protection=no
ibcmd infobase config extension list --db-path=<ib>                  # три раза
1cv8 DESIGNER /F <ib> /AgentMode /AgentPort <p> /AgentListenAddress 127.0.0.1 /AgentSSHHostKeyAuto /AgentBaseDir <dir>
# в одной сессии: config extensions properties get --all-extensions (три раза);
#                 config extensions properties get --extension=Проба2; config generation-id
ibcmd infobase config extension list --db-path=<ib>                  # пока агент подключён
```

**Поля.** На всех трёх платформах агент отдал те же записи, что `ibcmd`, и столько же: `name`,
`version`, `active`, `purpose`, `safe-mode`, `security-profile-name`,
`unsafe-action-protection`, `used-in-distributed-infobase`, `scope`, `hash-sum`. Значения
совпали, в том числе `hash-sum` побайтно. Порядок записей тоже совпал. У агента логические
поля приходят JSON-логическими значениями, у `ibcmd` — `yes`/`no`. Пустые `version` и
`security-profile-name` — пустая строка у обоих. Префикса имени (`name-prefix`) нет ни у
агента, ни у `ibcmd config extension list`, ни на одной из трёх платформ. `extensions list`
раннера подтверждает префикс у `ibcmd` отдельно, снимком применённого расширения, а у
агента такого снимка нет. Поэтому `name_prefix` у агента — `null`
([`CTR.WIRE.EXTENSIONS-INVENTORY-DATA`](../../spec/rules/wire/extensions-inventory-data.md)).

Форма ответа агента та же, что в замере #187: на `--all-extensions` — одно сообщение `success`,
записи в его `body`; на `--extension=<имя>` — сообщение `extension-properties` без `success`.

**Время**, секунды:

| | 8.3.24.1819 | 8.3.27.2342 | 8.5.1.1529 |
| --- | ---: | ---: | ---: |
| `ibcmd config extension list`, процесс | 2,37–2,46 | 2,43–2,53 | 2,44–2,59 |
| агент: `properties get --all-extensions` в открытой сессии | 0,011 | 0,011–0,012 | 0,011 |
| агент: `config generation-id` в той же сессии | 0,011 | 0,011 | 0,011 |
| агент: запуск и первая сессия | 1,5 | 1,9 | 1,3 |

Пока агент подключён к базе, `ibcmd config extension list` той же базы отказывает за
0,4–0,6 с: `rc=−1`, «Ошибка исключительной блокировки информационной базы.» (cp866,
8.3.27). После `common disconnect-ib` тот же вызов проходит за 2,5 с. Поэтому раннер,
выбрав `ibcmd`, сначала отключает живого агента от базы
(`release_for_another_executor`, #644), а `status --deep` на КА платил за список 14–20 с
(«Фазы `status --deep` на файловой КА 2.6.2.59 (#603)»).

**Вывод.** Агент Конфигуратора на 8.3.24, 8.3.27 и 8.5.1 отдаёт список расширений базы со всеми
полями `ibcmd config extension list` одной командой в уже открытой сессии, за сотые доли
секунды. Список для `status --deep` и `pull --all` можно брать у агента без второго процесса.
Префикс имени для `extensions list` агент не даёт.

**`status --deep` на КА со списком у агента.** Тот же день, стенд `scripts/bench` (КА на
8.3.27.2342, проект `p-new`, 113 тыс. файлов, база без расширений), release-сборка ветки #631.
Команда `v8-runner --json-message --log-level debug status --deep`, `live: true`, исполнители по
умолчанию, два вызова подряд без живого агента перед первым:

| Вызов | Вся команда | Подготовка агента | `generation-id` | Список расширений | `extensions.provider` |
| --- | ---: | ---: | ---: | ---: | --- |
| первый | 17,95 с | 12,77 с | 0,26 с | 0,39 с | `agent`, `reused: false`, `kept: true` |
| второй | 3,40 с | 0,05 с | 0,26 с | 0,40 с | `agent`, `reused: true`, `kept: true` |

Процесс `ibcmd` не запускался. Живой агент после второго вызова остался подключённым и снят
`agent stop`. Прежде список занимал 13,9–20,3 с, а второй вызов — 31,9 с.

### Git после публикации полного `pull` на файловых КЗ и КА (#692)

Замер 12.11.2026 на Windows 11, Intel i5-12600KF, Git 2.54.0, 1С 8.3.27.2342.
Стенды — копии демонстрационных файловых баз. КЗ — Бухгалтерия для Казахстана
3.0.75.1, 25 327 файлов. КА — Комплексная автоматизация 2.6.2.59, 120 013 файлов
(демонстрационная копия, отличная по размеру от стенда `p-new`). КА измерена на ADATA
LEGEND 900 (NVMe, NTFS), КЗ на этом NVMe и Toshiba HDWN180 (SATA HDD, NTFS).

```text
cargo build --release --locked --bin v8-runner
v8-runner --config <v8project.yaml> --json-message --log-level debug pull --force main
ibcmd infobase config export --data=<data> --db-path=<copy> --user=<user> --password= <new-dir>
```

Раннер измерялся поверх уже закоммиченного дерева, с трассой `V8TR_ACTION_LOG_FILE`.
Прямой экспорт каждый раз писал в новый каталог. Между прогонами дожидались фоновой
очистки, кэш ОС не сбрасывали. Проверяли `index=<число файлов> changed=0 untracked=0`,
чистое дерево после `pull`, `Configuration.xml` и число файлов прямой выгрузки без
`ConfigDumpInfo.xml`. SHA-256 исходных файлов `.1CD` совпали до и после.

**Варианты, отдельный фазовый эксперимент.** Секунды, по одному опыту на каждом стенде.
Побайтное сравнение обнаружило одинаковое содержимое у всех файлов пары. На Windows
переносили `mtime` и время создания, которое Git for Windows использует как `ctime`.
Хеши по стадии считали через временный Git-индекс с `update-index --info-only` и
`ls-files`; их совпадение с индексом проверено для этого дерева.

| Стенд NVMe | Сравнение байтов | Перенос времён | Подмена каталога после переноса | `git status` после переноса | Хеши Git по стадии |
| --- | ---: | ---: | ---: | ---: | ---: |
| КЗ | 6,37 | 1,54 | 0,31 | 0,57 | 13,15 |
| КА | 27,57 | 8,04 | 1,12 | 2,06 | 59,89 |

У КА в том же эксперименте подмена без переноса времён заняла 0,72 с, `git status` —
66,03 с. Эксперимент с отметками времени демонстрирует поведение Git for Windows для
одинакового дерева. Для применения в раннере нужна проверка на деревьях с изменившимися
Git-атрибутами, фильтрами и метаданными на других ОС. Хеши по стадии сами по себе не
обновляют индекс рабочей копии, что требуется действующим правилом полной выгрузки.

Выбран перенос запуска фоновой очистки за Git-обновление индекса и запись памяти.
Он убирает одновременное чтение нового дерева и удаление старого, сохраняет подмену
переименованием и обновление Git-индекса в той же команде. На КЗ на HDD проба с
`V8_RUNNER_BACKUP_REMOVAL_DELAY_MS=60000` дала 8,65 с в `git status` против 10,31 и
11,13 с без задержки. В самой правке запуск определяется завершением записи памяти.

На первой паре на КА (изменение порядка очистки отдельно) `git status` сократился
с 59,63 до 53,16 с, вся фаза Git-памяти с 62,82 до 56,66 с. Полный `pull` занял
229,65 и 230,83 с, прямой `ibcmd` — 144,58 с. Экспорт в стадию был на 2,60 с дольше
второго прогона, два чтения поколения суммарно — на 4,60 с.

На КЗ на HDD по два прогона `upstream/master` (`fd41189a`), правки очистки и прямого
`ibcmd` дали медианы 150,36, 167,34 и 91,60 с. `git status` занял 9,61–9,66 с у
`master` и 9,60–10,40 с у правки. Сам прямой экспорт колебался от 39,12 до 144,08 с.
Ускорение полного `pull` на HDD этими прогонами не подтверждено.

**Итоговая сборка с восстановлением после первого переименования.** По одному замеру
на NVMe для каждой строки. Базовая сборка — `fd41189a`. Прямой экспорт на КА взят из
той же серии на этой копии, до повторного запуска итоговой сборки.

| Стенд и исполнитель | Вся команда, с | Экспорт в стадию, с | Перечень стадии, с | Публикация¹, с | `git status`, с | Git и память², с | Два чтения поколения, с |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| КЗ, `master` | 50,63 | 22,32 | 0,48 | 0,30 | 10,92 | 11,64 | 9,66 |
| КЗ, итоговая сборка | 46,21 | 22,81 | 0,37 | 0,24 | 9,19 | 9,91 | 7,94 |
| КЗ, прямой `ibcmd` | 20,99 | — | — | — | — | — | — |
| КА, `master` | 229,65 | 137,22 | 2,17 | 1,16 | 59,63 | 62,82 | 15,77 |
| КА, итоговая сборка | 244,90 | 148,61 | 2,33 | 2,08 | 56,00 | 59,27 | 21,93 |
| КА, прямой `ibcmd` | 144,58 | — | — | — | — | — | — |

¹ От начала подмены до `published staged dump`. На `master` интервал включает запуск
фонового процесса, в итоговой сборке он запускается после записи памяти.
² Включает `git status`; колонки частично перекрываются.

Итоговая фаза `git status` сократилась на 1,73 с на КЗ и 3,62 с на КА в этих прогонах.
На КА увеличилось полное время, в том числе экспорт в стадию на 11,39 с и два чтения
поколения на 6,16 с. Разница с прямым `ibcmd` — 25,22 с на КЗ и 100,32 с на КА.
Остаток сверх бюджета #555 (3 с на этих замерах) — 22,22 и 97,32 с соответственно.

#### Проверка вариантов #693 и отложенного обновления индекса

12.11.2026, те же копии КЗ и КА на NVMe, Windows 11 и платформа 8.3.27.2342.
По одному замеру в порядке локальный `ibcmd`, `ibsrv` через PID, затем SSH того же
`ibsrv`. Базы и каталоги экспорта изолированы. Между чтениями поколения выполнялась
полная выгрузка, поколение сверялось после остановки сервера.

```text
ibcmd infobase config generation-id --data=<data> --db-path=<copy> --user=<user>
ibcmd infobase config export --data=<data> --db-path=<copy> --user=<user> <empty-dir>
ibsrv --data=<separate-data> --db-path=<copy> --enable-extended-designer-features --enable-ssh-gate --disable-direct-gate --schedule-jobs=deny ...
ibcmd infobase config generation-id --pid=<pid>
ibcmd infobase config export --pid=<pid> <empty-dir>
# В SSH: common connect-ib; config generation-id;
# config dump-config-to-files --dir=<dir>; config generation-id; common disconnect-ib
```

| Стенд | Локальный экспорт, с | Локальные экспорт и два поколения, с | Холодный `ibsrv` и три команды через PID¹, с | Тёплая последовательность SSH², с |
| --- | ---: | ---: | ---: | ---: |
| КЗ | 47,93 | 54,26 | 52,91 | 53,19 |
| КА | 256,82 | 273,12 | 328,19 | 98,94 |

¹ От старта сервера до ответа на второе чтение. Остановка сервера сверх интервала.
² Сеанс запущен после PID-экспорта, без стоимости запуска и остановки сервера.

Через PID два чтения вместе заняли 0,28 с на КЗ и 0,35 с на КА после запуска сервера.
В SSH те же чтения заняли 0,53 и 1,59 с. Выгрузки трёх исполнителей совпали побайтно
по SHA-256, включая `ConfigDumpInfo.xml`: 25 328 и 120 014 файлов. На малой копии
второй SSH-клиент получил отказ конфигурационной блокировки, а прямой `ibcmd` —
отказ исключительной блокировки. В непрерывной SSH-сессии импорт модуля и
`config update-db-cfg --dynamic-disable` сменили результат последующего
`config generation-id`. Экспорт содержал метку, а прямой `ibcmd` после остановки
вернул новое поколение. На КЗ холодный PID уже превышает бюджет на 1,98 с сверх
допустимого до работы с исходниками. Разница между холодным PID и тёплым SSH на КА
требует отдельной парной проверки: порядок и прогрев в этом опыте различались.

В дополнительном запуске на КЗ агент Конфигуратора выполнил полную выгрузку за
84,66 с, два запроса поколения заняли около 0,05 с, полный цикл — 88,45 с. Пакетная
комбинация `/GetConfigGenerationID /DumpConfigToFiles <dir> /GetConfigGenerationID`
на малой копии 8.3.27.2342 вернула один токен и не создала выгрузку.

В Git-эксперименте восемь независимых временных индексов, заполненных через
`update-index --index-info`, выполнили `update-index --info-only` на стадии в
логических путях набора. Нормализованные записи совпали с исходными Git-индексами.
Время нормализации — **4,84 с** на КЗ и **24,20 с** на КА, проверка потерь перед
подменой отдельно — **0,49 с** и **2,66 с**. На малом примере с уже индексированным
CRLF и `core.autocrlf=true` `hash-object --stdin-paths` дал другой OID, чем `git add`.
Сырые хеши отличаются от Git-хешей и на КЗ. Для отложенного обновления индекса
поэтому нужно получить эквивалентные хеши до потери байтов опубликованной версии.
Нормализацию ещё предстоит вынести с критического пути, например перекрыв её
работой экспортёра и проверив финальное состояние стадии.

Повтор всей команды на сборке с восстановлением корня-ссылки, по одной паре на NVMe.
Команды и проверка дерева те же, что в предыдущем разделе.

| Стенд | `pull --force`, с | Прямой `ibcmd`, с | `git status`, с | Два чтения поколения, с | Разница, с | Бюджет #555, с |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| КЗ | 81,28 | 50,92 | 10,71 | 12,51 | +30,36 | 3,00 |
| КА | 368,63 | 196,63 | 59,38 | 26,96 | +172,00 | 3,93 |

На КА экспорт внутри раннера занял 261,66 с. Абсолютные времена отдельных экспортов
колебались между прогонами, поэтому разница одной пары не является оценкой стабильного
оверхеда. Оба дерева Git остались чистыми, все выгрузки содержали ожидаемое число
файлов. SHA-256 исходных `.1CD` совпали. Бюджет полного `pull` по этим прогонам остаётся
невыполненным. Выбор исполнителя и путь записи памяти сохранены.

### Время чтения поколения при полной выгрузке КЗ и КА (#693)

Замер 13.11.2026, Windows 11, 1С 8.3.27.2342 и 8.5.1.1529. По одной
независимой файловой копии демонстрационных КЗ 3.0.75.1 и КА 2.6.2.59 на версию,
под C:\tmp на NVMe. В 1С открывали только копии; размер и отметка записи исходных
1Cv8.1CD до и после совпали. В таблицах секунды, один опыт на строку, без
сброса кэша. Во время части опытов шли параллельные проверки на других копиях,
поэтому абсолютные времена между отдельными опытами не сравниваются как медианы.

```text
ibcmd infobase config generation-id --data=<data> --db-path=<copy> --user=Администратор --password=
ibcmd infobase config export --data=<data> --db-path=<copy> --user=Администратор --password= <empty-dir>
1cv8 DESIGNER /F <copy> /N Администратор /P "" /AgentMode /AgentPort <port>
     /AgentListenAddress 127.0.0.1 /AgentSSHHostKey <key> /AgentBaseDir <exchange> /DisableStartupDialogs
# SSH без терминала (Paramiko 5.1.0): options set --show-prompt=no --output-format=json
# common connect-ib; config generation-id; common disconnect-ib;
# [экспорт отдельным ibcmd в варианте с разрывом подключения]
# common connect-ib; config generation-id
# Вариант полной выгрузки живым агентом:
# config generation-id; config dump-config-to-files --dir=<relative-dir>; config generation-id
v8-runner --config <v8project.yaml> --json-message --log-level debug pull --force main
```

| Стенд | Два последовательных прямых вызова ibcmd | Запрос агента до/после переподключения | Отключение + подключение | ibcmd generation-id при подключённом агенте |
| --- | ---: | ---: | ---: | --- |
| КЗ, 8.3.27 | 36,897 + 21,678 | 0,052 + 0,095 | 0,545 + 4,055 | исключительная блокировка |
| КЗ, 8.5.1 | 5,100 + 6,549 | 0,063 + 0,063 | 0,124 + 0,875 | исключительная блокировка |
| КА, 8.3.27 | 13,490 + 15,019 | — | — | — |
| КА, 8.5.1 | 10,510 + 10,943 | — | — | — |

Токены прямых вызовов совпали в каждой паре, на КЗ токен агента после
переподключения совпал с ответом до отключения и с прямым ответом ibcmd.
На КА в двух версиях агент при первом подключении ответил
DesignerAlreadyConnectedToInfoBase, а команда config generation-id закрыла SSH.
Журнал приложений Windows указал исключение 0xc0000005 в config.dll. Попытка
с отдельным рабочим каталогом и явным SSH-ключом дала тот же результат на КА;
контроль с повторным открытием SSH-канала на КА 8.3.27 завершился Channel closed.
Первоначальный такой же отказ на КЗ 8.3.27 исчез при повторе с отдельным рабочим
каталогом и явным ключом. Это наблюдения конкретных копий и запусков.

Справка ibcmd help config на 8.5.1 перечисляет generation-id и export как
отдельные команды, у экспорта нет параметра для выдачи токена поколения. Одно
чтение не устанавливает, менялась ли основная конфигурация между началом и
концом выгрузки. Смена инструмента во время операции также требует учёта
расширений: агент и пакетный Конфигуратор читают их применённое поколение,
ibcmd — загруженное (#653, #687). Два чтения тем же исполнителем и проверка
расхождения закреплены [правилом о смене поколения](../../spec/rules/use-cases/a-base-changed-during-a-dump-is-named-and-not-remembered.md).

Дополнительно на КА 8.5.1 проверен локальный PID-шлюз автономного сервера:

```text
ibsrv --data=<separate-data> --db-path=<copy> --name=bench693 --enable-ssh-gate
      --disable-direct-gate --schedule-jobs=deny --http-address=127.0.0.1
      --http-port=<port> --ssh-address=127.0.0.1 --ssh-port=<port> --ssh-host-key=<key>
ibcmd --pid=<pid> infobase config generation-id
```

С `--enable-extended-designer-features` команда чтения не ответила за 20 с
от запуска первого запроса; без него сервер сообщил ready, но команда чтения
не завершилась за 65 с. Серверы и команды пробы остановлены. Для КЗ и КА на
8.3.27 [данные PR #695](https://github.com/IngvarConsulting/v8-runner-rust/pull/695) показывают другую картину: после запуска сервера два
чтения через PID заняли 0,28 и 0,35 с соответственно. Цикл холодного сервера
в том опыте был медленнее прямой выгрузки на обоих стендах; для КЗ и КА
соответственно 52,91 против 47,93 с и 328,19 против 256,82 с.

Полная выгрузка КЗ на 8.5.1.1529, один прогон каждой последовательности:

| Последовательность | Чтение до | Выгрузка | Чтение после | Всего чтения |
| --- | ---: | ---: | ---: | ---: |
| Прямой ibcmd между двумя отдельными вызовами generation-id | 3,848 | 132,661 | 21,680 | 25,528 |
| В одной уже подключённой сессии агента | 0,403 | 398,923 | 0,014 | 0,417 |

Обе выгрузки вернули успех и содержали Configuration.xml и 25 329 файлов,
включая ConfigDumpInfo.xml. Токены поколения совпали до и после обеих выгрузок.
Агент уложил чтение в 1 с, но сама выгрузка в этой паре заняла на 266,262 с
больше. Порядок не чередовали, поэтому разница не является устойчивой
оценкой скорости.

SHA-256 файлов Configuration.xml и ConfigDumpInfo.xml в двух выгрузках совпали.

КЗ 8.5.1, проба с разрывом подключения агента: последнее чтение в живой
сессии 0,014 с, отключение 0,767 с, отдельная полная выгрузка ibcmd 86,529 с,
подключение 0,827 с, чтение 0,063 с. Запросы и смена подключения суммарно
1,671 с. Токен совпал с двумя прямыми чтениями и при полностью агентской
выгрузке. В каталоге 25 329 файлов с Configuration.xml и ConfigDumpInfo.xml.
Этот опыт шёл после двух других полных выгрузок; цена самого экспорта
в этой последовательности не сравнивается с предыдущим прогоном. Время запуска
и первого подключения агента в этом опыте (11,782 и 4,795 с) исключено
из замера уже живого агента.

На той же копии КЗ 8.5.1 полный pull выпуска 0.17.1 (fd41189a), поверх
Git-коммита из прямой выгрузки, занял 68,174 с снаружи процесса и 66,629 с
по квитанции. Исполнитель ibcmd, причина whole. В трассе два отдельных
generation-id заняли 3,448 и 5,179 с (всего 8,627 с), экспорт в стадию —
36,407 с, перечень стадии — 0,493 с, Git status — 11,189 с, вся фаза Git
и хеш-памяти — 12,303 с. Трасса показала index=25328 changed=0 untracked=0
для набора. Непосредственная проверка Git застала временные метаданные
фонового резерва; после их удаления дерево было чистым. Разница абсолютного
времени с прежним прямым экспортом в этой последовательности непригодна
для сравнения с бюджетом, поскольку один только экспорт в стадию в позднем
прогоне стал короче с 132,661 до 36,407 с. Длительности отдельных процессов
generation-id в одной трассе не зависят от такого сравнения.

### Дополнительная матрица полной выгрузки КЗ и КА (#693)

13.11.2026, Windows 11, КА 2.6.2.59 и КЗ 3.0.75.1, независимые рабочие копии из первой серии. Флаг C:/tmp/v8-pull-matrix.measuring исключал перекрытие измерений платформы. Оригиналы в 1С не открывались.

#### Разбор первого подключения агента на КА

Контроль: запущен только агент на нужной копии, отдельные рабочий каталог, SSH-ключ и каталог обмена. SSH-клиент Paramiko, Администратор с пустым паролем, shell без псевдотерминала. Для обеих версий исключили первый common connect-ib, который в предыдущих опытах отвечал DesignerAlreadyConnectedToInfoBase. Стартовая команда:

~~~text
1cv8 DESIGNER /F <copy> /N Администратор /P "" /AgentMode /AgentPort <port>
  /AgentListenAddress 127.0.0.1 /AgentSSHHostKey <key> /AgentBaseDir <exchange>
  /Out <log> /DisableStartupDialogs /DisableStartupMessages
# options set --show-prompt=no --output-format=json
# config generation-id
~~~

- 8.3.27.2342. SSH был готов через 22,286 с. Первый generation-id закрыл SSH через 11,147 с. Журнал Application зарегистрировал 1cv8.exe, config.dll, исключение 0xc0000005 (offset 0xde233). Отсутствие второго подключения само по себе сбой не устраняет.
- 8.5.1.1529. SSH был готов через 20,006 с. Запрос без подключения вернул success с пустым телом за 0,246 с. Затем common connect-ib вернул success за 4,723 с и config generation-id вернул действительный токен за 0,487 с. Токен совпал с прежним результатом ibcmd той же копии. Ранний ответ DesignerAlreadyConnectedToInfoBase в этой пробе не возник.


#### Полная выгрузка КА на 8.5.1.1529

В повторе на той же копии первый config generation-id вернул
DesignerNotConnectedToInfoBase за 0,011 с. Явное common connect-ib прошло
за 2,099 с. После подключения первый валидный токен получен за 0,229 с.
В уже подключённой сессии config dump-config-to-files --dir=full завершился
за 748,066 с, чтение после выгрузки заняло 0,011 с. В каталоге 120 015
файлов, в том числе Configuration.xml и ConfigDumpInfo.xml. Два чтения
поколения в одной сессии заняли 0,240 с. common disconnect-ib после второго
чтения занял 0,449 с.


В той же серии после чтения за 0,011 с и отключения за 0,449 с выполнен
отдельный ibcmd config export за 199,216 с. Затем живой процесс агента
подключён повторно за 2,653 с и прочитал поколение за 0,241 с. Чтения и
смена подключения суммарно 3,354 с сверх экспорта. Отдельное отключение
после проверки заняло 0,155 с.


Третий вариант в той же серии: отдельное чтение ibcmd 7,979 с, полная
выгрузка ibcmd 164,690 с, второе чтение 42,686 с (в сумме 50,665 с
на поколение). Порядок вариантов не чередовали, что могло влиять на прогрев кэша.
Расхождение между отдельными чтениями ограничивает сравнение времени.


Все три варианта завершились успешно. В каждом каталоге 120 015 файлов,
включая Configuration.xml и ConfigDumpInfo.xml. Токены до и после всех
трёх вариантов совпали. Команда отдельного экспорта:
~~~text
ibcmd infobase --data=<data> --db-path=<copy> config export <empty-dir>
      --user=Администратор --password=
~~~


SHA-256 файлов Configuration.xml и ConfigDumpInfo.xml совпал для всех трёх
вариантов. Состав проверен по числу файлов, наличию двух корневых XML и их хешам.


#### Полная выгрузка КЗ на 8.3.27.2342

В отдельной серии SSH стал доступен за 8,198 с и common connect-ib занял
0,773 с. Два чтения вокруг полной выгрузки в живой сессии заняли
0,063 и 0,010 с (всего 0,073 с). Выгрузка длилась 240,088 с и содержала
25 328 файлов вместе с Configuration.xml и ConfigDumpInfo.xml.
Отключение перед внешним экспортом заняло 0,177 с.


В гибриде чтение до экспорта — 0,010 с, отключение — 0,177 с,
отдельная выгрузка ibcmd — 24,365 с, повторное подключение того же живого
процесса — 0,592 с, чтение после — 0,063 с. Чтения со сменой подключения
заняли 0,842 с. В каталоге гибрида также 25 328 файлов, токены совпали.
После проверки агент отключён (0,125 с) и остановлен. Отдельный прямой
экспорт без агента не повторяли: в прежней серии на 8.3.27 зафиксированы
47,93 с экспорта и 54,26 с вместе с двумя чтениями. Различие времени
экспорта между сериями нельзя приписать агенту.


#### Сводная матрица

По одному опыту на вариант. Для прямых прогонов 8.3.27 приведены данные
[прежней серии](https://github.com/IngvarConsulting/v8-runner-rust/pull/695).
Для ibcmd указана сумма двух процессов чтения поколения.
Колонка гибрида учитывает два чтения агента, отключение и подключение.
Время выгрузки измерялось отдельно и приведено в скобках.

| Стенд | Отдельные вызовы ibcmd (экспорт) | Живой агент (экспорт) | Гибрид (экспорт) |
| --- | ---: | ---: | ---: |
| КЗ 8.3.27.2342 | 6,33 с (47,93 с, прежняя серия PR #695) | 0,073 с (240,088 с) | 0,842 с (24,365 с) |
| КЗ 8.5.1.1529 | 25,528 с (132,661 с, первый проход) | 0,417 с (398,923 с, первый проход) | 1,671 с (86,529 с, первый проход) |
| КА 8.3.27.2342 | 16,30 с (256,82 с, прежняя серия PR #695) | 0,316 с (665,470 с, параметры запуска как у раннера) | 3,536 с (327,838 с) |
| КА 8.5.1.1529 | 50,665 с (164,690 с) | 0,240 с (748,066 с) | 3,354 с (199,216 с) |

Отдельные прямые пробы чтения без экспорта на КА 8.3.27 дали 13,490 и
15,019 с. Приведённые старые сравнения относятся к тем же приложениям
и версиям платформы, но выполнялись в других сериях. Абсолютные времена
старых и новых прогонов нельзя складывать и использовать как доказательство
выполнения бюджета. Живой агент укладывается в 1 с на чтениях во всех четырёх стендах,
но полная выгрузка агентом в новых опытах заметно медленнее ibcmd. Гибрид
уложился в 1 с на КЗ 8.3.27, на КЗ 8.5.1 и КА в обеих версиях цену задаёт смена
подключения. Одно чтение не проверяет изменение во время выгрузки. Токены
разных инструментов для расширений имеют разный смысл (#687).

#### Свойства расширения при загрузке без применения (#687)

Windows, 1С 8.5.4.2028, новая файловая ИБ с синтетическим расширением. Создание:
`ibcmd infobase --data=<tmp>/ibcmd --db-path=<tmp>/ib create --import=<tmp>/cf --apply --force`.
Начальное расширение загружено через `DESIGNER /LoadConfigFromFiles <tmp>/ext -Extension Расширение1`
и применено через `/UpdateDBCfg -Extension Расширение1 -Dynamic-`. Затем изменён комментарий
параметра сеанса и выполнено `ibcmd infobase --data=… --db-path=… config import --extension=Расширение1 <tmp>/ext1`
без применения (5,663 с). Последний шаг — `config apply --extension=Расширение1 --force --dynamic=disable`
через тот же `ibcmd` (2,997 с).

| Наблюдение | До загрузки | Загружено, не применено | После применения |
| --- | --- | --- | --- |
| `ibcmd config generation-id --extension=Расширение1` | `dda6da86…` (5,156 с) | `4828cc78…` (4,078 с) | `4828cc78…` (4,589 с) |
| Агент `config generation-id --extension=Расширение1` | `dda6da86…` (24 мс) | `dda6da86…` (28 мс) | `4828cc78…` (22 мс) |
| `hash-sum` агента (`config extensions properties get --all-extensions`) и `ibcmd config extension list` | `3abahq8QXKfFBkhhDQNyTZOkJOA=` | тот же | `SCjMeHEr09sQ5fbXsiW8ItNHIxY=` |

Агент опрашивался по loopback после `options set --show-prompt=no --output-format=json`
и `common connect-ib`. JSON свойств расширения остался тем же до применения. Оба
`hash-sum` декодируются в соответствующее применённое поколение. Время запроса свойств
агента не зафиксировано: замерщик получил ответ, но ждал оболочку другого вида.
На установках 8.3.24.1819, 8.3.27.2342 и 8.5.1.1529 пакетный Конфигуратор
отказал из-за отсутствия лицензии. Повторная подготовка через `ibcmd config extension create`,
`config import` и `config apply` прошла, но прямой `/AgentMode` на этих базах не открыл
слушателя за 12 с и не оставил `/Out`. Строки таблицы относятся к 8.5.4.2028.



Контроль аутентификации на той же копии КА 8.3.27.2342: сохранён
/F <copy> и остальные параметры старта, из командной строки убраны
/N и /P; имя Администратор и пустой пароль по-прежнему переданы только
SSH. SSH стал доступен за 4,731 с, common connect-ib вернул success за
1,774 с, config generation-id выдал токен за 0,196 с. Токен совпал с
предыдущим прямым ibcmd. Ранний сбой тем самым ограничен конкретным
состоянием или способом старта на этой копии. Сама версия платформы и
копия КА способны вернуть токен через агент.


Для полной серии на той же КА 8.3.27 применили параметры старта
управляемого агента раннера. Пользователь и пароль передавались только
при входе по SSH. Команда запуска:

~~~text
1cv8 DESIGNER /IBConnectionString File=<copy> /AgentMode /AgentPort <port>
  /AgentListenAddress 127.0.0.1 /AgentSSHHostKey <key> /AgentBaseDir <exchange>
  /Out <log>
~~~

SSH доступен за 10,488 с. После успешного common connect-ib за 2,800 с
config generation-id вернул токен за 0,280 с.


config dump-config-to-files --dir=full завершился за 665,470 с.
Последующее чтение того же поколения в живой сессии заняло 0,036 с,
оба чтения вокруг выгрузки — 0,316 с.


После чтения за 0,036 с отключение заняло 0,990 с, прямой ibcmd экспорт
в гибриде 327,838 с, переподключение того же живого процесса 2,291 с,
последнее чтение 0,219 с. Сумма чтений и смены подключения — 3,536 с
сверх экспорта. В обоих каталогах 120 014 файлов, включая Configuration.xml
и ConfigDumpInfo.xml. Токены всех чтений совпали, в том числе с отдельным
чтением ibcmd из первой серии. Повторный прямой экспорт без агента не
запускали, так как замер 256,82 с уже записан в PR #695.

#### Сверка файлов полной выгрузки

Проверка SHA-256 за пределами измеряемых интервалов. Агент и гибрид
на 8.3.27 дали одинаковые пути и байты во всех файлах: 25 328 на КЗ,
120 014 на КА. На КА 8.5.1 все три выгрузки имели одинаковые 120 015
путей. Прямой ibcmd и гибрид побайтно совпали по всему дереву. У агента
отличались четыре Form.xml и девять Template.xml. В 250 элементах
цветов диаграмм явные значения заменены на `auto`, например
`chColor` со значением `#FFFFFF` и `labelsColor` со значением
`style:FormTextColor`. Токены поколения, Configuration.xml и
ConfigDumpInfo.xml совпали. Равенство токенов здесь не гарантирует
побайтовое равенство при выборе другого исполнителя.

### Фазы `pull` по изменениям на УНФ (#694)

13.11.2026, Windows 11, NVMe, 1С 8.5.1.1529. Файловая копия демонстрационной
УНФ 3.0.13.374, 67 903 файла в области обхода. Предварительная серия: копия УНФ
3.0.14.187 из исходного замера тогда ещё не была подготовлена, её замер — в разделе
[«Повтор на УНФ 3.0.14.187»](#повтор-на-унф-3014187-694) ниже, и он замещает эту серию.
Сценарий `pull-common1` из `scripts/bench` ветки
`measure/release-0.17`: комментарий-метка в модуле `ОбщегоНазначения`
загружался в копию базы до отсчёта, после выгрузки проверяли метку. Локальный
описатель стенда указывает на копию и её Git-проект. Сборки — выпуск 0.17.1
(`fd41189a`) и та же версия с дополнительной debug-трассировкой (`fbc7fddb`).

```powershell
python scripts/bench/bench.py run --stand copy-unf85 --scenario pull-common1 --reps 1 --executor runner --executor runner-live --executor agent --executor batch --runner <v0.17.1.exe> --stands-root <scratch> --flag <scratch-flag> --flag-text baseline
python scripts/bench/bench.py run --stand copy-unf85 --scenario pull-common1 --reps 1 --executor runner --executor runner-live --runner <instrumented.exe> --stands-root <scratch> --flag <scratch-flag> --flag-text instrumented
```

На стенде использовали отдельный `V8_RUNNER_STATE_DIR` под `C:\tmp`.
Стендовый скрипт останавливал только агента копии и брал каталог пользователя
по фактическому логину. После отказа восстановления через `push` из-за
поддержки поставщика исходный модуль восстановили пакетным Конфигуратором.
Восстановление и прогрев не входят в замер. По одному измерению на вариант,
порядок не чередовали. Во время части серии готовился Git-индекс КА, поэтому
разница между двумя сборками не измеряет эффект трассировки.

| Исполнитель | Вся команда, с |
| --- | ---: |
| 0.17.1, холодный | 24,03 |
| 0.17.1, живой агент | 15,04 |
| С трассировкой, холодный | 17,23 |
| С трассировкой, живой агент | 11,92 |
| Голый агент с запуском, подключением и остановкой | 11,68 |
| Пакетный Конфигуратор | 7,62 |

У голого агента сама SSH-команда выгрузки после подключения заняла 6,10 с.
Это ориентир для сравнения с живым агентом, отдельного замера полного тёплого
вызова не было. Холодный раннер с трассировкой превысил время пакетного
Конфигуратора на 9,61 с при бюджете 3 с.

| Фаза трассы | Холодный, с | Живой, с |
| --- | ---: | ---: |
| Первое чтение поколения | 0,153 | 0,180 |
| Проверка Git перед выгрузкой | 1,565 | 1,466 |
| Перечень до выгрузки (параллельно чтению поколения и проверке Git) | 1,543 | 1,421 |
| Отметка начала, подготовка стадии и путей агента | 0,001 | 0,002 |
| Разбор прежней описи (параллельно выгрузке) | 0,073 | 0,076 |
| Команда выгрузки агента | 6,939 | 6,819 |
| Проверка и перенос удалений, включая разбор новой описи | 0,355 | 0,358 |
| Наложение стадии | 0,004 | 0,004 |
| Запись описи и уборка стадии | 0,033 | 0,070 |
| Второе чтение поколения | 0,001 | 0,001 |
| Перечень после выгрузки | 2,558 | 2,331 |
| Учёт записанных файлов после перечня | 0,275 | 0,306 |
| Запись хеш-памяти | 0,036 | 0,043 |

Разбор новой описи внутри строки переноса удалений занял 0,107 и 0,105 с.
После окончания первого перечня до старта выгрузки оставалось 0,169 и 0,218 с.
В обоих прогонах конец перечня пришёлся на ещё работающую проверку Git.
Проверка Git и два обхода объясняют основную долю измеренных накладных расходов.
Подготовка стадии и путей в этих опытах занимала миллисекунды.

В отдельной пробе с каталогом состояния по умолчанию платформа вернула
`ConfigFilesError` при записи модуля через выставленную ссылку на стадию.
Последующие пробы голого агента с символической ссылкой и junction, в том
числе с более длинным путём, прошли. Ошибка в формальной серии на том же
экземпляре базы с отдельным коротким каталогом состояния не повторилась.
Установленного объяснения платформенной ошибки нет.

На разрешённой копии КА 2.6.2.59 (8.3.27.2342) подготовительный полный
`pull` создал 120 013 файлов. Серия `pull-common1` на КА не выполнена.

### Повтор на УНФ 3.0.14.187 (#694)

13.11.2026, Windows 11, NTFS, Git 2.54.0. Отдельная файловая копия `C:\tmp\v8-694-unf14187\ib\1Cv8.1CD` из разрешённого оригинала `D:\1С_ДЕМО\SmallBusinessDemo\1Cv8.1CD`. Размер оригинала 2 807 439 360 байт, SHA-256 оригинала и начальной копии `DE926BC451787EAD39BDEBE3E386E6699FDA9A6846279FB982F978E4646E0417`. Конфигурация в выгрузке 3.0.14.187, 69 367 файлов. Подготовка дерева через `git fast-import` и штатный индекс Git, затем повторный полный `pull --force main` с `by_git=true`, `index=69367 changed=0 untracked=0`. Обычный Git после завершения фоновой очистки показал чистое дерево.

Сценарий `pull-common1` из `scripts/bench` (`measure/release-0.17`, `6b3a8f67`), адаптированный локально для копии с администратором и исполнения с уже подключённым голым агентом. Исполнителя `agent-live` и этой адаптации в `scripts/bench` нет: замер по репозиторию не повторяется. Перед каждой измеряемой командой пакетный Конфигуратор загружал один комментарий в `CommonModules/ОбщегоНазначения/Ext/Module.bsl` через `/LoadConfigFromFiles -partial -listFile … /UpdateDBCfg -Dynamic-`. Все семь зачётных запусков подтвердили наличие своего маркера. Четыре зачётных запуска раннера ответили `INCREMENTAL`. У холодного раннера `reused: false`, у живого `reused: true`; у обоих `kept: true`. Запуски сериализованы общим файлом `C:/tmp/v8-pull-matrix.measuring`.

```text
python bench.py run --stand unf14187 --scenario pull-common1 --reps 1 --runner <0.17.1>
    --executor runner --executor runner-live --executor agent --executor agent-live --executor batch
python bench.py run --stand unf14187 --scenario pull-common1 --reps 1 --runner <fbc7fddb>
    --executor runner --executor runner-live
```

Пакетный Конфигуратор получает свежую опись и выгружает в пустой каталог: `/DumpConfigToFiles <out> -update -configDumpInfoForChanges <cdi>`. Голый агент использует `config dump-config-to-files --dir=d --update --config-dump-info-for-changes=cdi.xml`. Холодный замер включает подъём агента, соединение, выгрузку и завершение. В замере живого голого агента старт, подключение и `config generation-id` сделаны заранее; часы охватывают только фактическую выгрузку того же изменённого модуля. Числа — по одному измерению на исполнитель, у живого раннера есть отдельный прогрев, не учтённый в таблице.

| Исполнитель | 0.17.1 `fd41189a`, с | С трассировкой `fbc7fddb`, с |
|---|---:|---:|
| Раннер, без поднятого агента | 12,52 | 13,17 |
| Раннер, с подключённым живым агентом | 8,85 | 15,42 |
| Голый агент, старт до завершения | 19,47 | |
| Голый агент, выгрузка в уже подключённой сессии | 3,93 | |
| Голый пакетный Конфигуратор | 11,42 | |

При бюджете #555 в 3 с холодные прогоны уложились (+1,10 и +1,75 к пакетному Конфигуратору). Живые прогоны превысили бюджет (+4,92 и +11,49 к голому подключённому агенту). Живой прогрев в сборке с трассировкой занял 7,46 с (+3,53), в выпуске — 7,49 с (+3,56). Измеренный разброс объясняется в первую очередь временем самой команды платформы и второго обхода. Сравнение не подтверждает, что трассировка вызвала увеличение длительности.

| Фаза, с | Выпуск, холодный / живой | С трассировкой, холодный / живой |
|---|---:|---:|
| Первое поколение | 0,156 / 0,175 | 0,164 / 0,257 |
| Перечень дерева до выгрузки | 1,541 / 2,240 | 1,775 / 1,433 |
| Git-сторож после поколения, параллельно перечню | — | 1,842 / 1,536 |
| Пауза после завершения перечня до старта выгрузки | 0,317 / 0,222 | 0,226 / 0,353 |
| Отметка, создание стадии, подготовка ссылок суммарно | — | 0,001 / 0,001 |
| Разбор старой описи, параллельно выгрузке | — | 0,123 / 0,096 |
| Платформа, выгрузка | 3,922 / 4,531 | 4,124 / 9,792 |
| Проверка и перенос удалений | — | 0,275 / 0,400 |
| ↳ Разбор новой описи, входит в предыдущую строку | — | 0,091 / 0,141 |
| Наложение стадии | — | 0,002 / 0,004 |
| Запись описи и уборка стадии | — | 0,027 / 0,044 |
| Второе поколение | 0,001 / 0,001 | 0,001 / 0,001 |
| Перечень дерева после выгрузки | 0,719 / 0,723 | 0,746 / 2,557 |
| Учёт написанного после перечня | — | 0,239 / 0,301 |
| Запись памяти хешей | — | 0,036 / 0,041 |

Отдельная пауза 1,7 с из #694 на этой серии не воспроизвелась. Между первым поколением и выгрузкой основное время заняли параллельные Git-сторож и перечень. Подготовка путей агента занимает 1 мс. Разбор описи вложен в фазу удаления, время фаз не суммируется с параллельной работой.

В обоих наборах стенд восстановлен пакетным Конфигуратором (23,26 и 29,32 с вне измерений), затем обычный `pull` обновил память, Git подтвердил чистое дерево. Исходный модуль совпал побайтно с коммитом подготовки. Оригинал не открывался платформой.

### Повтор сценария pull-common1 на КА 2.6.2.59 (#694)

13.11.2026, Windows 11, NTFS, Git 2.54.0. Две отдельные файловые копии
одной редакции КА 2.6.2.59, по 120 013 файлов на 8.3.27.2342 и 120 014
на 8.5.1.1529. Для 8.3.27 использовался стенд после обычного полного
pull в Git-проекте. На 8.5.1 сначала выполнили полный pull, затем
создали Git-индекс. Поэтому в серии 8.5.1 раннер записывал хеши байтов,
а не хеши Git. Сравнения выпуска и сборки с трассировкой проводились
на одинаковой памяти внутри каждого стенда.

Команды те же, что для УНФ, с `--stand matrix-ka83` и `--stand matrix-ka85`.
Стенды использовали общий флаг. Каждый вариант измерен один раз, порядок
фиксированный. Отдельные прогревы живого раннера исключены. Применение
метки, проверка файлов и восстановление выполнялись вне замера. В живом
варианте голого агента до замера выполнены подключение и generation-id.
Раннер во всех зачётных прогонах сообщил INCREMENTAL. Признак reused
соответствовал холодному или живому режиму, метка подтверждена в каждом
варианте.

| Исполнитель | КА 8.3.27, с | КА 8.5.1, с |
| --- | ---: | ---: |
| Выпуск 0.17.1, холодный | 21,87 | 18,62 |
| Выпуск 0.17.1, живой | 14,72 | 12,67 |
| С трассировкой, холодный | 32,33 | 20,04 |
| С трассировкой, живой | 39,70 | 13,31 |
| Голый агент, с запуском и остановкой | 20,12 | 15,55 |
| Голый агент, уже подключённый | 12,07 | 12,85 |
| Пакетный Конфигуратор | 10,82 | 16,47 |

| Разница с лучшим голым исполнителем того же режима | КА 8.3.27, с | КА 8.5.1, с |
| --- | ---: | ---: |
| Выпуск 0.17.1, холодный | +11,05 | +3,07 |
| Выпуск 0.17.1, живой | +2,65 | −0,18 |
| С трассировкой, холодный | +21,51 | +4,49 |
| С трассировкой, живой | +27,63 | +0,46 |

Бюджет #555 во всех строках 3 с. На 8.3.27 заметно колебалось время
самого экспорта и обходов. По одному прогону нельзя приписать разницу
между сборками добавленной трассировке.

| Фаза, с | 8.3.27 выпуск холодный / живой | 8.3.27 трасса холодный / живой | 8.5.1 выпуск холодный / живой | 8.5.1 трасса холодный / живой |
| --- | ---: | ---: | ---: | ---: |
| Первое чтение поколения | 0,299 / 0,339 | 0,337 / 1,306 | 0,264 / 0,217 | 0,289 / 0,279 |
| Перечень до выгрузки | 4,742 / 4,709 | 4,850 / 13,746 | 2,765 / 2,943 | 2,821 / 3,123 |
| Проверка Git, параллельно перечню | — | 4,116 / 12,778 | — | 2,794 / 3,138 |
| Между концом перечня и стартом выгрузки | 0,606 / 0,446 | 0,051 / 0,209 | 0,387 / 0,332 | 0,255 / 0,287 |
| Подготовка путей агента | — | 0,002 / 0,002 | — | 0,001 / 0,001 |
| Разбор старой описи, параллельно выгрузке | — | 0,227 / 0,447 | — | 0,157 / 0,181 |
| Команда выгрузки | 6,626 / 6,640 | 17,490 / 18,495 | 6,310 / 6,407 | 6,625 / 7,060 |
| Проверка и перенос удалений | — | 0,496 / 1,119 | — | 0,474 / 0,482 |
| Разбор новой описи, входит в предыдущую строку | — | 0,149 / 0,320 | — | 0,137 / 0,130 |
| Наложение стадии | — | 0,002 / 0,115 | — | 0,002 / 0,002 |
| Запись описи и уборка стадии | — | 0,119 / 0,084 | — | 1,339 / 0,124 |
| Второе чтение поколения | 0,001 / 0,001 | 0,001 / 0,004 | 0,001 / 0,001 | 0,001 / 0,002 |
| Перечень после выгрузки | 2,295 / 1,715 | 1,840 / 3,736 | 1,310 / 1,412 | 1,358 / 1,517 |
| Учёт записанных после перечня | — | 0,365 / 0,740 | — | 0,167 / 0,153 |
| Запись хеш-памяти | — | 0,036 / 0,039 | — | 0,033 / 0,033 |

Перечень до выгрузки и проверка Git в трассе перекрываются. Исходная
пауза 1,7 с после перечня на КА также не воспроизвелась.

После каждого блока исходный модуль восстановлен пакетным Конфигуратором.
Обычный pull синхронизировал память; Git подтвердил чистое дерево и
совпадение исходного модуля с начальным коммитом. Размер и UTC-время
записи оригинальной базы совпали до и после.

## Выгрузка агента по изменениям за точкой соединения и `AppData\Local` (#735)

Замер 14.11.2026, Windows 11 Pro, файловая база — копия БП КЗ (`E:\stands\v8-runner\bench-kz\ib`).
Задача [#735](https://github.com/IngvarConsulting/v8-runner-rust/issues/735): почему
`pull` по изменениям живым агентом раннера 0.17.x отказывает `ConfigFilesError` «Каталог не
обнаружен …», а разовым агентом проходит. Код раннера не менялся: голый агент Конфигуратора,
поднятый сценарием (`1cv8 DESIGNER /F <ib> /AgentMode … /AgentBaseDir <каталог>`), и та же
команда, что отдаёт раннер:

```text
config dump-config-to-files --dir=target/<случай>/out --update --config-dump-info-for-changes=dump-info/<случай>.xml
```

`target/<случай>` — точка соединения (`mklink /J`) в каталоге пользователя агента
(`<AgentBaseDir>/0`), ведущая в каталог стадии; `out` за ней не создан, если не сказано иное.
Опись — снятая с базы, в которой у общего модуля `ОбщегоНазначенияКлиентСервер` обнулён
`configVersion`: агент обязан выгрузить этот модуль. «Итог» — выгрузил ли агент модуль. Каталоги
`AgentBaseDir`: `C:\Users\<u>\AppData\Local\Temp\v8r735` («AppData\Local»), `C:\ProgramData\v8r735`,
`C:\Users\<u>\v8r735p` (корень профиля), `C:\Users\<u>\Documents\v8r735d`,
`C:\Users\<u>\AppData\Roaming\v8r735r` и каталог на `E:`.

### 8.5.4.2028

| `AgentBaseDir` | Стадия | Как видна агенту | `out` заранее | Итог |
| --- | --- | --- | --- | --- |
| AppData\Local (C:) | E: | точка соединения, `--dir` — `out` за ней | нет | `ConfigFilesError`, ошибка 3 |
| AppData\Local (C:) | E: | точка соединения | да | `ConfigFilesError`, ошибка 3 |
| AppData\Local (C:) | E: | `--dir` — сама точка соединения | — | `ConfigFilesError`, ошибка 3 |
| AppData\Local (C:) | C: | точка соединения | нет | `ConfigFilesError`, ошибка 3 |
| AppData\Local (C:) | — | обычный каталог, без ссылки | — | выгрузил, 2 файла |
| E: | E: | точка соединения | нет | выгрузил, 2 файла |

### 8.3.27.2342

| `AgentBaseDir` | Стадия | Как видна агенту | Итог |
| --- | --- | --- | --- |
| AppData\Local (C:) | E: | точка соединения | `ConfigFilesError`, ошибка 3 |
| `C:\ProgramData` | E: | точка соединения | выгрузил, 3 файла |
| `C:\ProgramData` | `C:\ProgramData` | точка соединения | выгрузил, 3 файла |
| E: | корень профиля (C:) | точка соединения | выгрузил, 3 файла |
| E: | `C:\ProgramData` | точка соединения | выгрузил, 3 файла |
| корень профиля (C:) | E: | точка соединения | выгрузил, 3 файла |
| `Documents` (C:) | E: | точка соединения | выгрузил, 3 файла |
| `AppData\Roaming` (C:) | E: | точка соединения | выгрузил, 3 файла |

Матрицу первой таблицы на 8.3.27.2342 сняли тем же сценарием с тем же итогом; её файл
перезаписал прогон 8.5.4.2028 (каталог результатов очищался перед прогоном), сохранились
прогоны второй таблицы. Текст отказа во всех случаях один:

```text
ConfigFilesError: Каталог не обнаружен '<AgentBaseDir>\0\target\<случай>\out\CommonModules\ОбщегоНазначенияКлиентСервер.xml'.
3(0x00000003): Системе не удается найти указанный путь.
```

**Вывод.** Агент Конфигуратора, чей `AgentBaseDir` лежит под `C:\Users\<u>\AppData\Local`, не
выгружает файлы с `--update` за точкой соединения: ни в несуществующий `out`, ни в созданный
заранее, ни в саму ссылку, ни при ссылке в пределах того же диска C:. Обычный каталог там же
работает. Тот же агент с `AgentBaseDir` в корне профиля, в `Documents`, в `AppData\Roaming`, в
`C:\ProgramData` или на другом диске выгружает за ссылкой в любую сторону. Межтомовая ссылка и
несуществующий подкаталог причиной не являются. Живой агент раннера 0.17.0–0.17.3 держал
`AgentBaseDir` в `%LOCALAPPDATA%\v8-runner\agents\<ключ>\agent\base`, поэтому выгрузка по
изменениям живым агентом на Windows отказывала всегда. С 0.17.4 дом живого агента — в
`workPath/agent/live/<ключ16>` (`INV.PLATFORM.RUNNER-FILES-STAY-IN-THE-WORKING-COPY`).

Сырые строки: `E:\stands\v8-runner\bench-kz\probe735\probe735-8.5.4.2028.jsonl`,
`…\probe735b\probe735b-8.3.27.2342.jsonl`, `…\probe735c\probe735c-8.3.27.2342.jsonl`.

## `config generation-id` у базы с пользователями без `--user` на 8.5.4.2028 (#742)

Наблюдение 16.11.2026, Windows 11, платформа 8.5.4.2028, раннер 0.17.4 под Unica
v0.15.0-alpha.14. Демобаза восстановлена из `1cv8.dt` в `.local/db`. В её местном слое нет
`user`, только `connection: 'File=.local/db'`.

| вызов | исход |
| --- | --- |
| `pull --force` раннера: `ibcmd infobase --data <workPath>\ibcmd-data --db-path <база> config generation-id`, ввод закрыт | за 43 мин не завершился; `ibcmd` и раннер — по ядру, около 1700 с процессора каждый, у раннера 2,1 ГБ памяти |
| тот же вызов на копии базы, ввод из `/dev/null` | за 8 с 3,5 МБ stdout в UTF-8: «Для выполнения операции требуется аутентификация в информационной базе», затем `Имя пользователя: Имя пользователя: …` без перевода строки; сам не завершился |

`config generation-id` спрашивает так же, как `dump`, `restore` и `config reset` выше. Вопрос
повторяется без конца и на 8.5.4, а вывод в трубу на Windows идёт в UTF-8. На 8.3 он был в
OEM 866: см. замер #219. С 0.17.5 раннер снимает такой процесс по виду вывода
(`INV.PLATFORM.A-REPEATED-IBCMD-QUESTION-IS-AN-INFOBASE-USER-REFUSAL`). Живой прогон
исправления на этой базе — приёмка #742.

## Сервер отладки `dbgs`: запуск, адрес, готовность (#757)

[#757](https://github.com/IngvarConsulting/v8-runner-rust/issues/757), Windows,
платформа 8.3.27.2342; `dbgs.exe` есть и в `bin` установок 8.3.24.1819 … 8.5.4.2028.

- `dbgs --addr=127.0.0.1 --portRange=1560:1591 --notify=<файл>` выбирает свободный порт
  диапазона: если 1560 занят, берёт 1561. Фактический адрес `127.0.0.1:1561` он пишет
  в файл `--notify` в UTF-16 LE с BOM, без перевода строки.
- Явный `--port` уже занятого порта: код выхода 1, в выводе «Не удалось запустить сервер
  отладки: порт 1560 занят». Файл `--notify` не создаётся. Слушающий процесс не страдает.
- `--ownerPID=<pid>`: после завершения процесса-владельца `dbgs` выходит сам примерно
  через 3 с с кодом 0.
- Ответы на запросы к `http://127.0.0.1:<порт>`:

  | Запрос | Ответ |
  | --- | --- |
  | `GET /e1crdbg/rdbg` | 501 |
  | `POST` без `Content-Type: application/xml` | 406 |
  | `POST /e1crdbg/rdbg?cmd=getDbgTargets` с `Content-Type: application/xml`, тело пустое или с неизвестным `idOfDebuggerUI` | 400, JSON `{"#exception":"{http://v8.1c.ru/8.2/virtual-resource-system}Exception","exception":{…,"reason":400,"descr":"…UI+ - часть отладки не зарегистрирована"}}` |
  | `POST` на чужой путь `/e1crdbg/nope` | 404 |
  | `GET /` | 200, HTML в UTF-16 |

  Тот же запрос без заголовка `Accept` (так шлёт `reqwest`) получает тот же 400, но телом
  XML: `<exception xmlns="http://v8.1c.ru/8.2/virtual-resource-system" xsi:type="Exception"
  reason="400">`; с `Accept: */*` или `application/json` — JSON. Первый живой прогон
  `debug-server start` ждал только JSON и не дождался готовности.
  Ответ 400 с `reason: 400` приходит от обработчика rdbg без регистрации отладчика и без
  побочных эффектов. `attachDebugUI` регистрирует отладчик и для проверки не годится.
- Кластер: `ragent /agent /port 27540 /regport 27541 /range 27560:27591 /d <каталог>
  -debug -http -debugServerPort 27550 -debugServerAddr 127.0.0.1`.
  - `rmngr` получает `-debug -http -debugServerAddr`, `rphost` — ещё и `-debugServerPort 27550`.
  - Сам `ragent` позже запускает дочерний `dbgs.exe --addr=127.0.0.1 --port=27550`. Через
    8 с после старта агента `dbgs` ещё не было, через 18 с он слушал порт вместе с первым
    `rphost`.
  - Проба `getDbgTargets` выше отвечает и у этого сервера.
  - `taskkill /T` дерева `ragent` завершает и `dbgs`. Сервер — потомок агента, как `rmngr`
    и `rphost`.
- Явный свободный `--port=27650` тоже пишет адрес в файл `--notify`. Путь к файлу с
  кириллицей и пробелом (`…\папка отладки
.txt`) работает.
- `taskkill /PID` без `/F` останавливает `dbgs`, запущенный со скрытым окном: через 3 с
  процесса нет.
- Тонкий клиент 8.3.27.2342, запущенный `1cv8c ENTERPRISE /F <база> /DEBUG -http -attach
  /DEBUGGERURL http://127.0.0.1:<порт>` к `dbgs`, который поднял `debug-server start`,
  регистрирует на нём две цели файловой базы: `getDbgTargets` отвечает JSON со списком `id`,
  где `targetType` — `ManagedClient` и `ServerEmulation`, `infoBaseAlias` — `DefAlias`.
- Дополнительные замеры файлового `dbgs` приведены в разделах macOS arm64 (#809) и Linux (#813).

### Веб-клиент с HTTP-отладкой (#790)

Windows, платформа 8.3.27.2342, браузер Edge, Unica DAP. Файловая база — отдельная
копия БСП 3.1, опубликованная через частный экземпляр Apache Lounge 2.4.56
на `http://127.0.0.1:29390/bsp/`. Экземпляр был внешним для раннера.

- `webinst` создал `default.vrd`. Правка `<debug enable="true" protocol="http" url="…"/>`
  при работающем Apache не вступила в силу, и при входе веб-клиент ответил, что публикация
  не разрешает отладку. После перезапуска того же экземпляра адрес
  `?Debug=http%2Cattach&DebuggerURL=…` подключил веб-клиент.
- Прямой `POST /e1crdbg/rdbg?cmd=getDbgTargets` к `dbgs` дал 400 с исключением
  `virtual-resource-system`. В корне Apache ответ был 404, под `/bsp/` — 405.
  HTTP 200 страницы публикации тоже встречался до активации отладки.
- `webinst -publish … -descriptor <копия-шаблон.vrd>` сохранил элемент `debug` и
  проверенное значение `analytics.sessionMaxAge`. При перезаписи утилита нормализовала XML
  и удалила XML-комментарии.
- DAP зарегистрировал `WEBClient` и выдал `stopped` с `reason: breakpoint` для того же
  потока. Стек показывал `main:Module.ManagedApplication`, строку 48 в `ПередНачаломРаботыСистемы`.
  При отдельном HTTP-адресе клиентского `DebuggerURL` через переадресацию к тому же `dbgs`
  точка сработала повторно. Это различает URL публикации, клиентский маршрут отладки и адрес DAP.
- Автономная копия БСП на `ibsrv --debug=http --debug-server-url=http://127.0.0.1:29391`
  зарегистрировала `WEBClient` с псевдонимом базы `issue790` и остановилась на той же строке.
  При запуске без `--http-base` корень HTTP дал 200, а `/issue790` и `/issue790/` дали 404.
  Кластерная веб-отладка в этом замере не проверялась.
- Через раннер `publish --prepare-debug` для внешнего Apache вернул `route_unavailable`
  до настройки и дважды `external_route_verified` после неё. PID Apache и байты дескриптора
  при успешных проверках совпали. Для `standalone start --debug` подготовка вернула `ready`
  с URL в корне встроенного HTTP-сервера, а `standalone stop` подтвердил остановку `ibsrv` и `dbgs`.
  В обоих случаях изолированный Edge открыл точный URL из `launch web --web-debug --dry-run`.
  DAP остановил `WEBClient` на строке 48. Вызов системного обработчика URL в этот замер не входил.

### Автономный сервер `ibsrv` и отладка (#759)

Windows, 8.3.27.2342, файловая база через `ibsrv --db-path`, тонкий клиент `/S 127.0.0.1:<порт>\demo`.

- `ibsrv ... --debug=http --debug-address=127.0.0.1 --debug-port=27719`: сервер отладки
  обслуживает сам `ibsrv` (порт слушает его pid), отдельного `dbgs` нет; готов через 1 с.
  Он отвечает иначе, чем `dbgs`: `POST /e1crdbg/rdbg?cmd=getDbgTargets` — 400 с пустым
  телом, чужой путь — 404, `GET` — 501. `attachDebugUI` отвечает 406 при любых `Accept`,
  `Content-Type`, виде XML и имени базы (`demo`, `DefAlias`, адрес); `getDbgTargets` с
  непустым именем — тоже 406. Внешний отладчик протокола `rdbg` к такому серверу не
  подключается, хотя клиент с `/DEBUG -http -attach /DEBUGGERURL` на этот адрес работает
  (сеанс `1CV8C` виден в `ibcmd session list --pid`).
- `ibsrv ... --debug=http --debug-server-url=http://127.0.0.1:27800` при запущенном
  `dbgs --addr=127.0.0.1 --port=27800`: своего порта отладки `ibsrv` не открывает.
  Клиент с `/DEBUGGERURL http://127.0.0.1:27800` и сам `ibsrv` регистрируют цели на этом
  `dbgs`: `getDbgTargets` с `infoBaseAlias` = `demo` (значение `--name` у `ibsrv`) вернул
  цели `Server` и клиента; с `DefAlias` или адресом базы — пустой список.
- `taskkill /PID` без `/F` остановил `ibsrv` со встроенным сервером отладки за 3 с;
  процесса `dbgs` после него не было.
- Порядок можно обратить. `ibsrv --debug=http --debug-server-url=http://127.0.0.1:27800`
  поднимается и работает, пока `dbgs` на этом адресе нет. Потом запущен
  `dbgs --addr=127.0.0.1 --port=27800 --ownerPID=<pid ibsrv>`, затем клиент: через 2 с
  `getDbgTargets` (`infoBaseAlias` = `demo`) вернул цели `Server` и `ManagedClient`.
- `attachDetachDbgTargets` с `<attach>true</attach>` и id цели `Server` ответил 200:
  отладчик подключается к серверной цели этого `dbgs`.
- `taskkill /PID <ibsrv>` без `/F`: через 5 с нет ни `ibsrv`, ни `dbgs`, запущенного с
  `--ownerPID` его pid.
- Замена `dbgs` под работающим `ibsrv` не подтвердилась. Первый `dbgs` с `--ownerPID`
  убит, через 2 с на том же порту поднят второй. За 30 с `getDbgTargets` (`demo`) целей
  не вернул, и после запуска клиента с `/DEBUGGERURL` на этот адрес — тоже за 20 с.
  Без клиента целей не было и у первого `dbgs`: цель `Server` появляется вместе с сеансом.
- Ключ `--debug-server-url` есть в `ibsrv --help` установок 8.3.24.1819, 8.3.25.1633,
  8.3.26.1656, 8.3.27.2342, 8.5.1.1529 и 8.5.4.2028; живой запуск — только на 8.3.27.

## Частный Apache 2.4 и кластерная публикация на Linux (#610)

Ubuntu 24.04.4, Apache 2.4.58, 1С 8.5.1.1343, PostgreSQL 18.3-5.1C.
`ragent -port 23720 -regport 23721 -range 23724:23735 -d <реестр>` и
`ras cluster --port=23722 127.0.0.1:23720` запущены обычным пользователем.
`webinst -publish -apache24 -wsdir issue610 -dir <каталог> -connstr
'Srvr=127.0.0.1:23721;Ref=issue610;' -confpath <частный httpd.conf>` от обычного
пользователя завершился кодом 1 даже при доступном на запись конфиге. С правами
root вернул 0, добавил `_1cws_module` из выпуска платформы и записал `default.vrd`,
доступный пользователю Apache. Новый экземпляр от обычного пользователя ответил
HTTP 200 с заголовком `1C:Enterprise`. Трассировка в отдельном пространстве имён
зафиксировала `apache2 -v` и отсутствие сигналов от `webinst`. Контрольный
Apache в том же окружении сохранил PID, SHA-256 конфига и HTTP-доступ после
публикации, `SIGUSR1` и `SIGTERM` собственного Apache. У обоих процессов
были отдельные сессии. Остановка Apache в общей группе процессов прервала
контрольный экземпляр, поэтому частные серверы запускаются в отдельных сессиях.

### Публикация и откат через `sudo -n` (#768)

На той же Ubuntu 24.04.4 и платформе 8.5.1.1343 повторён цикл
`dbms start → cluster start → infobase create → sessions list → publish`
после вливания #731 (раннер `b64340f1811e9fd56a2394ed8ea0ebc850f55020`).
В PostgreSQL 18.3-5.1C создана отдельная пустая база. PostgreSQL, агент,
RAS и частный Apache запущены обычным пользователем каждый в своей
сессии. Под root `dbms start` и `cluster start` вернули код 2
(`environment_unavailable`) до запуска служб. Трасса `sessions list`
показала вызовы `rac` к RAS стенда и ни одного запуска `ras`.

Без правила sudoers `publish` получил от `sudo -n` ответ
`a password is required`. С правилом для полного вызова `webinst` из
`publish --dry-run` частный Apache отдал HTTP 200, заголовок страницы
`1C:Enterprise`. Для повторного вызова тому же `webinst` через
`Cmnd_Alias` задали `rlimit_fsize=1` в sudoers. Утилита вернула 1,
раннер — 4 (`platform_failure`). После отката SHA-256 `httpd.conf` и
`default.vrd` совпали с исходными, страница снова вернула HTTP 200.
`find <localPath> <workPath> -uid 0` был пуст после опубликования и отката.
После `web stop → cluster stop → dbms stop` процессов стенда не осталось.
PID системного Apache и SHA-256 `/etc/apache2/apache2.conf` совпали до и
после цикла. Временное правило sudoers удалено.

### Сервер отладки `dbgs` на Linux (#768)

Ubuntu 24.04.4 LTS x86_64, ядро 6.8.0-149-generic, 1С 8.5.1.1343.
Агент запущен обычным пользователем в отдельной сессии с пустым реестром:

```sh
ragent -port 27540 -regport 27541 -range 27560:27591 -d <реестр> \
  -debug -http -debugServerPort 27550 -debugServerAddr 127.0.0.1
```

В двух прогонах `dbgs --addr=127.0.0.1 --port=27550` появился через
2,5 и 3,8 с после запуска агента. Родитель `dbgs` — `ragent`.
`ss -ltnp` показал слушатель `dbgs` на `127.0.0.1:27550`. POST с
пустым телом, `Content-Type: application/xml` и `Accept: application/json`
на `/e1crdbg/rdbg?cmd=getDbgTargets` вернул HTTP 400 и JSON с
`exception.reason: 400`.

Через пять секунд после `SIGTERM` только процессу `ragent` его
`rmngr`, `rphost` и `dbgs` остались живы с PPID 1, в исходной группе.
После `SIGTERM` этой группе живых процессов тестового сеанса не осталось.

На той же платформе `attachDebugUI` с двумя полями из #768 вернул
HTTP 400 (`Error transforming XML data`). С XML-декларацией,
`options/foregroundAbility=false` и без заголовка `Accept` результат —
HTTP 200 с `result=registered`. Обёртка `request` без пространства имён.
Поля `infoBaseAlias`, `idOfDebuggerUI` и `options` находятся в
`http://v8.1c.ru/8.3/debugger/debugRDBGRequestResponse`, вложенный
`foregroundAbility` наследует это пространство имён. HTTP 200 получен
для `DefAlias`, имени базы из `Ref` и обеих форм адреса базы.

После `launch thin --debug` `getDbgTargets` через 3 с вернул `Server`,
а через 6 с — `Server` и `ManagedClient`. Обе цели появились только
при запросе с именем базы из `Ref` (`debug768`). При `DefAlias`,
`127.0.0.1:28565\debug768` и `Srvr=127.0.0.1:28565;Ref=debug768;`
ответ остался пустым. `seanceId` обеих целей совпал с UUID сеанса
`1CV8C` из `sessions list`.

В первом прогоне от `victor` рабочий процесс попытался открыть файл
`.lic` из `/var/1C/licenses` с `O_RDWR` и получил `EACCES`. Файл
имел режим `0644` и принадлежал `usr1cv8`. В успешном прогоне отдельный
стенд запущен от `usr1cv8` с собственным каталогом и реестром. Лицензия
разработчика позволила загрузить тестовую конфигурацию и запустить
тонкий клиент. Права на файл лицензии остались прежними.

## Сквозная отладка файловой ИБ на Linux (#778)

26.11.2026, Ubuntu 24.04.5 LTS x86_64, ядро 6.8.0-151-generic, 1С 8.3.27.2490,
v8-runner 0.19.0 (`1384e890`). Тонкий клиент запущен под обычным пользователем
`usr1cv8` в Xvfb с отдельной файловой копией БСП 3.1.

- `v8-runner --json-message debug-server start --owner-pid 358662` → 0,
  `owner: runner`, PID 358666, `infobase_alias: DefAlias`, URL
  `http://127.0.0.1:17808`. Раннер запустил `dbgs` рядом с `1cv8c` с
  `--portRange=17808:17839`. Файл `--notify` содержал адрес в UTF-16 LE с BOM.
  `POST /e1crdbg/rdbg?cmd=getDbgTargets` без регистрации вернул HTTP 400 с
  исключением `virtual-resource-system`.
- `attachDebugUI` с `infoBaseAlias=DefAlias` вернул HTTP 200 и `registered`.
  `v8-runner --json-message launch thin --debug http://127.0.0.1:17808` → 0,
  PID клиента 358702. Через 14,91 с опрос `getDbgTargets` с тем же алиасом и
  идентификатором отладчика вернул HTTP 200 с целями `ManagedClient` и
  `ServerEmulation`. У обеих `infoBaseAlias: DefAlias`.
- `v8-runner --json-message debug-server stop <session>` → 0,
  `action: stopped`, `stopped_pid: 358666`. Владелец в этот момент оставался жив.
- Повторный `debug-server start --owner-pid 358662` → 0, PID 359139 и порт
  17809. После завершения владельца PID 359139 исчез из `/proc` за 2,8 с.
  `debug-server stop <session>` → 0, `nothing_to_stop`, `stale_record: true`.
  Контрольная проверка подтвердила отсутствие обоих PID `dbgs` и слушателей
  на портах 17808 и 17809.

## Версии агента кластера и временного RAS (#213)

Замер 16.11.2026 на Windows. Отдельный `ragent` 8.3.27.2074 запущен с `/agent /port 49951
/regport 49952 /range 49953:49966 /d <временный каталог>`. Информационные базы не создавались.
Четыре процесса `ras cluster --port=<порт> 127.0.0.1:49951` запущены из установок в таблице.
Каждый `rac` запускался из каталога соответствующего RAS.

| Версия RAS и `rac` | `rac agent version` | `rac cluster list` |
| --- | --- | --- |
| 8.3.27.2074 | 0, `8.3.27.2074` | 0, поля `cluster`, `host`, `port` (`49952`) |
| 8.3.27.2342 | 0, `8.3.27.2342` | `0xFFFFFFFF`, версии клиента и сервера различаются |
| 8.3.24.1819 | 0, `8.3.24.1819` | `0xFFFFFFFF`, версии клиента и сервера различаются |
| 8.5.4.2028 | 0, `8.5.4.2028` | `0xFFFFFFFF`, версии клиента и сервера различаются |

Во всех отказах сервер назван `8.3.27.2074`, клиент — версия RAS из таблицы.
`agent version` возвращает версию RAS, а успешный `cluster list` подтверждает
работу пары с агентом той же сборки. Все четыре порта RAS, `49967`–`49970`,
слушались на `0.0.0.0` с PID соответствующих процессов (`netstat -ano -p tcp`).
`ras help cluster` у 8.3.27.2074 показывает `--monitor-address` для шлюза HTTP-монитора.
Ключа адреса сокета администрирования в справке нет. После замера все процессы стенда
и их слушатели исчезли, временный каталог удалён.

## Свойства окна обслуживания кластера (#212)

Замер 16.11.2026, Windows 11, 1С 8.3.27.2074 и отдельный Postgres Pro 1C
17.11. База создана штатным `rac infobase create --create-database`.
Проверку состояния делал `rac infobase info --cluster=<uuid> --infobase=<uuid>`
с реквизитами кластера и ИБ. В ответе были поля `sessions-deny`,
`scheduled-jobs-deny`, `denied-from`, `denied-to`, `denied-message`,
`denied-parameter` и `permission-code`. У открытой базы даты, сообщение,
маркер и код были пустыми.

При `v8-runner sessions deny --jobs --message maintenance --code <код>`
RAC показывал `sessions-deny: on`, `scheduled-jobs-deny: on`, сообщение и UUID
маркера в двойных кавычках и заданный код. Даты оставались пустыми.
`v8-runner sessions allow` возвращал 0, снимал запрет сеансов, очищал маркер,
сообщение и код, восстанавливал исходное состояние заданий. Проверены
исходные значения `scheduled-jobs-deny: off` и `on`. Кластер, база,
публикация PostgreSQL и временный каталог убраны.

## Сеансы автономного сервера с проверкой SSH-ключа (#212)

Замер 16.11.2026, Windows, `ibsrv` 8.3.27.2074, копия DemoAccountingKz с пользователем
ИБ. Прямой SSH-клиент сверил ключ в соединении, аутентифицировался методом
`password` и открыл подсистему `scop`. Подменный сервер на loopback с другим ключом
подтвердил, что завершение рукопожатия не дошло до запросов аутентификации.

Обмен `VER 00000001`, `list-session-info` и `terminate-session` совпал с кадрами #188.
У завершения UUID в little-endian GUID по смещению 128 двоичного тела, без сообщения
тело занимает 184 байта. Сообщение добавляется в UTF-16LE с завершающим нулём,
дескриптором числа кодовых единиц и выравниванием до 8 байт. При значениях до
U+00FF тег дескриптора заканчивается на `11 43`, иначе — на `11 41`. Клиенты
`ibcmd` 8.3.27.2342 и 8.5.4.2028 отправили такой же запрос с кириллицей к серверу
8.3.27.2074. Серверные сборки этих версий в данном замере не проверены.

Прямой запрос с сообщением «Ж😀» завершил выбранный сеанс тонкого клиента.
Ответ содержал выбранный UUID по смещению 72, повторный список подтвердил его
исчезновение и сохранение другого сеанса. У отсутствующего UUID ответ размером
40 байт, без записи сеанса.

## Текст BSL применённой конфигурации (#762)

Замер 19.11.2026, Windows, 1С 8.3.27.2342, файловая база, раннер `9c718f3a` (master).
Проект из `tests/fixtures/designer/configuration` и `tests/fixtures/designer/extension`
(набор расширения назван `Расширение1`, как само расширение; в общий модуль
`Расш1_ОбщийМодуль1` добавлен текст). Рецепт: `download <SET> --state db --output <файл>`
(исполнитель `designer`, `/DumpDBCfg`), затем `convert <файл> --to xml --output <каталог>`
(`ibcmd`, временная база). Хеш — SHA-256 после снятия UTF-8 BOM и замены CRLF на LF.

| Шаг | Основная: хеш пакета `.cf` / модуль в базе / модуль в рабочем дереве | Расширение: `.cfe` / в базе / в дереве |
| --- | --- | --- |
| После применения | `8d4fb522` / `8ea47395` / `8ea47395` | `8acc6ccb` / `d6a35b98` / `d6a35b98` |
| Правка, `push --no-apply` | `8d4fb522` / `8ea47395` / `a10bc28d` | `8acc6ccb` / `d6a35b98` / `c06b3124` |
| Повторная выгрузка без изменений | `8d4fb522` (тот же пакет) | — |
| `apply` | `983c2900` / `a10bc28d` / `a10bc28d` | `add14172` / `c06b3124` / `c06b3124` |

- Загрузка без применения конфигурацию базы данных не меняет, применение меняет; повторный
  `/DumpDBCfg` без изменений даёт побайтно тот же пакет.
- Расширение, загруженное в базу, но ни разу не применённое, `download --state db` не находит:
  в конфигурации базы данных его нет (отказ платформы «расширение … не найдено»).
- Время на этой маленькой конфигурации: `download --state db` ≈ 1,1 с, `convert` ≈ 3,5 с.
- Не замерено: кластер и автономный сервер (`/DumpDBCfg` там — тот же путь `download --state db`),
  `ibcmd config save --db`, неудачное применение, повторная выгрузка расширения, модуль с паролем
  и поставка без исходников, неактивное расширение, большая конфигурация.

## Тонкий клиент на комьюнити-лицензии и `/DisableStartupDialogs` (#784)

Замер 19.11.2026, Windows 11, 1С 8.3.27.2342 и 8.5.4.2028, комьюнити-лицензия. Файловая база с
пользователем `Админ` (копия базы стенда `auth-probe`).

- `1cv8c ENTERPRISE /DisableStartupDialogs /IBConnectionString File=<ib> /N Админ /P <пароль>`:
  в журнале регистрации `_$Session$_.Authentication` и `_$Session$_.Start`, затем выход с кодом 1
  через 1,6 с (8.5.4 — 4,1 с); `/Out`: «Запрещено использование окон. Передан ключ
  DisableStartupDialogs.». С `/DisableStartupMessages` — то же.
- Без `/DisableStartupDialogs` тот же клиент показывает окно комьюнити-лицензии («…предназначена
  для проектирования, разработки, тестирования и демонстрации программ…», кнопка OK) и
  продолжает работу.
- Толстый клиент (`1cv8 ENTERPRISE`) с ключом на той же базе работает: окна лицензии он не
  показывает.
- С неверным паролем и без ключа тонкий клиент показывает окно входа «Доступ к информационной
  базе».
- После правки #784 на этой базе: `v8-runner launch thin` с верным паролем — клиент работает через
  10 с; `launch thin`, `launch thick` и `launch ordinary` с неверным паролем — окно входа «Доступ к
  информационной базе», процесс жив.
- Не замерено: купленная лицензия, Linux и macOS.

## Выбор пользователя при входе через ОС ([Unica #3197](https://github.com/IngvarConsulting/unica/issues/3197))

27.11.2026, Windows, 1С 8.5.4.2028, изолированная файловая ИБ. В ИБ заранее настроили
аутентификацию текущей учётной записи Windows и отдельного пользователя 1С.

- `1cv8c ENTERPRISE /F <ib>` без `/N` и `/P` всё равно вошёл под привязанной учётной записью ОС.
  В журнале регистрации появились `Authentication` с видом данных `513` и `Session.Start`.
- Тот же вызов с `/WA-` открыл окно 1С с выбором имени и полем пароля. До ввода реквизитов
  журнал показывал попытку стандартной аутентификации без назначенного пользователя (`518`).
- На кандидате раннера `launch thin --interactive-login` открыл эту форму. После выбора
  второго пользователя в журнале появились `Authentication` (`518`) и `Session.Start` с его
  именем. Обычный `launch thin` и `infobase check` использовали сохранённого администратора.
  Во всех трёх вызовах файлы настроек проекта совпали побайтно.

## Проверка входа без выгрузки ([Unica #2554](https://github.com/IngvarConsulting/unica/issues/2554))

20.11.2026, Apple M3 Max, macOS 27.2 (26B123), arm64, нативные утилиты
1С 8.3.27.2074 из `/opt/1cv8/8.3.27.2074/`. Отдельные APFS-копии файловой Sendbox
(`1Cv8.1CD`, 2 023 890 944 байта), пользователь из настроек проекта, пароль пустой.
Исходную базу не открывали. Таблица показывает время отдельных процессов, без
накладных расходов раннера. Серии шли последовательно, кэш ОС не сбрасывали.

| Проба | Код выхода | Ответ | Время, с |
| --- | --- | --- | --- |
| `ibcmd config generation-id`, первый запуск | 0 | 40 шестнадцатеричных знаков | 22,983 |
| `ibcmd config extension list` | 0 | пустой список расширений | 9,552 / 9,924 |
| `ibcmd config generation-id`, повторный запуск | 0 | 40 шестнадцатеричных знаков | 9,701 |
| Конфигуратор, пустой пароль (без `/P`) | 0 | `/Out`: 40 шестнадцатеричных знаков | 9,704 / 9,336 / 9,477 |
| Конфигуратор, неверный пароль | 1 | `/Out`: «Пользователь ИБ не идентифицирован» | 9,484 / 9,379 |
| Конфигуратор, неверное имя | 1 | тот же ответ | 9,325 |
| Конфигуратор, несуществующий файловый путь | 1 | `/Out`: «Информационная база не обнаружена!» | 2,756 / 2,766 |

```text
ibcmd infobase --data=<scratch>/ibcmd-data --db-path=<copy> config generation-id --user=<user> --password=
ibcmd infobase --data=<scratch>/ibcmd-data --db-path=<copy> config extension list --user=<user> --password=
1cv8 DESIGNER /F <copy> /N <user> /DisableStartupDialogs /DisableStartupMessages /GetConfigGenerationID /Out <scratch>/out -NoTruncate
```

В трёх парных запусках на одной новой копии чередовали порядок команд, каждый
процесс стартовал из отдельного пустого каталога. `ibcmd config extension list`:
10,384 / 9,619 / 9,837 с, медиана 9,837 с. Пакетный Конфигуратор:
9,340 / 9,337 / 9,308 с, медиана 9,337 с (выигрыш около 5%). Все команды
завершились с кодом 0 и ожидаемым ответом, текущие каталоги остались пусты.
Отдельная проба с `/P` и следующим пустым аргументом вернула код 1 без токена
за 9,394 с. На этой сборке пустой пароль с именем пользователя сработал без `/P`.

В отдельном повторе с `/DumpResult <scratch>/result` запустили Конфигуратор из пустого
временного каталога. Содержимое файла совпало с кодом выхода: это дополнительное число
не различило неверный пароль и отсутствие базы. При отсутствующем пути Конфигуратор
также оставил `1Cv8.cgr.cfl` и `1Cv8.1CD.cfl` в своём текущем каталоге. У
`ibcmd config generation-id` с явно
неверным `--password` и закрытым stdin после приглашения повторно ввести пароль
всё равно появились валидный токен и код выхода 0. Токен и код выхода сами по себе
не подтверждают принятие переданного пароля.

Управляемый агент на той же версии и копии (`/F <copy> /AgentMode /AgentPort <port>
/AgentListenAddress 127.0.0.1 /AgentSSHHostKey <key> /Out <out> /AgentBaseDir <dir>`,
реквизиты только в SSH) принял пустой пароль. Ключ создан командой
`ssh-keygen -t ed25519 -N "" -f <key>`. Клиент Paramiko подключился к выделенному
порту loopback с `AutoAddPolicy` и пустым паролем, открыл shell и отправил
`options set --show-prompt=no --output-format=json`. Подъём и SSH заняли 5,742 с,
настройка JSON — 0,012 с, ответ `success` от `common connect-ib` — 1,339 с.
С начала запуска до подтверждения прошло 7,201 с, последующий
`common disconnect-ib` — 0,496 с. С неверным паролем клиент получил
`Authentication timeout`, а `/Out` — «Пользователь ИБ не идентифицирован».
Для отсутствующего файлового пути SSH завершался с EOF, `/Out` остался пустым.
После 35,576 с повторов пробу прекратили. Платформа создала у отсутствующей цели
`1Cv8.1CD.cfl` и `1Cv8.cgr.cfl`. Один успешный замер не подтверждает устойчивый
выигрыш. Кластерная цель и сравнение с `pull` в этой серии не замерены.

### Сравнение с полным `pull`, 20.11.2026

Тот же Mac и та же файловая Sendbox, новые APFS-копии и одинаковые настройки
пользователя и платформы. Команды запускали из отдельных проектов с пустым каталогом
исходников. Один прогон на команду:

| Команда | Код раннера | Время процесса, с | Результат |
| --- | --- | --- | --- |
| `v8-runner 0.18.0 --config <project>/v8project.yaml --infobase origin --json-message pull main --force` | 0 | 75,571 | `ibcmd`, полная выгрузка 51 535 файлов |
| кандидат 0.18.1, те же глобальные ключи, `infobase check` | 0 | 10,539 | `data.platform_version: "8.3.27.2074"` |
| кандидат, `infobase check`, неверный пароль | 4 | 9,383 | `connection_failed` |
| кандидат, `infobase check`, отсутствующий файловый путь | 2 | 0,010 | `infobase_not_found`, путь не создан |

После проверок в рабочей области не осталось файлов раннера. Отсутствовавшие
родительские каталоги `workPath/temp` созданы и пусты. Обычные служебные файлы
1С в каталоге существующей копии базы не относятся к выводу раннера.
Повтор собранного раннера после ревью на новой копии подтвердил вход и версию
`8.3.27.2074` за 9,665 с, без новых файлов за пределами каталога базы.

Кластер Docker с 1С 8.5.4.1878 и отдельным RAS отвечал. RAS подтвердил
регистрацию существующей базы. Пакетный Конфигуратор с `/S <host>:1541\<ref>`
и `/GetConfigGenerationID` вернул код 1 и отказ серверной лицензии на существующей
базе (29,964 и 2,740 с), в том числе с неверным пользователем (26,133 с).
У отсутствующей регистрации прервали ожидание после 45 с, подтверждённого итога
от Конфигуратора не получено. Успешный вход в кластер на этом стенде не подтверждён.

## Выгрузка применённого расширения с точкой в имени (#796)

Замер 21.11.2026. Windows, платформа 8.3.27.2342, отдельная файловая копия БСП 3.1.

`ibcmd infobase config extension create --name=Демо.Документ` отказал с кодом 2 и
сообщением о недопустимом имени. В XML существующего тестового расширения
`_ДемоПустоеРасширение` изменили `Properties/Name` на `Демо.Документ`. Конфигуратор
принял `/LoadConfigFromFiles <XML> -Extension _ДемоПустоеРасширение`, затем
`/UpdateDBCfg -Extension _ДемоПустоеРасширение` (оба вызова — код 0).
`ibcmd infobase config extension info --name=Демо.Документ` вернул точное имя и
`active: yes`.

`ibcmd infobase config save --db --extension=Демо.Документ expected.cfe` и
Конфигуратор `/DumpDBCfg <CFE> -Extension Демо.Документ` успешно выгрузили
применённое расширение. Разобранные через `ibcmd config export --file=<CFE>` деревья
совпали по относительным путям и SHA-256 обоих файлов. В `Configuration.xml` —
имя `Демо.Документ` и версия `1.0.1.1`.

## Файловая ИБ из CF или DT через CREATEINFOBASE (Windows, 8.3.27.2342)

23.11.2026, Windows x64, клиент и `ibcmd` 1С 8.3.27.2342. Каждая цель — отдельный
новый каталог временного стенда. CF собран из репозиторного тестового набора Designer.
DT получен командой `infobase dump --output template.dt` из временной ИБ после применения
этого CF. Вызовы:

```text
1cv8 CREATEINFOBASE "File='<target>';" /DisableStartupDialogs /DisableStartupMessages /Out <log>
1cv8 CREATEINFOBASE "File='<target>';" /UseTemplate <input.cf> /DisableStartupDialogs /DisableStartupMessages /Out <log>
1cv8 CREATEINFOBASE "File='<target>';" /UseTemplate <template.dt> /DisableStartupDialogs /DisableStartupMessages /Out <log>
ibcmd infobase create --db-path=<target> --load=<input.cf> --apply --force
```

Все четыре вызова завершились с кодом 0. `CREATEINFOBASE` создал `1Cv8.1CD` в каждом
случае. Для CF журнал Конфигуратора дошёл до принятия изменений. Для CF и DT проверочная
выгрузка `DESIGNER /DumpConfigToFiles` вернула 0 и дала по два BSL-файла.
`ibcmd` с `--force` сообщил об успешном обновлении конфигурации базы данных. Без
`--force` тот же вызов запросил подтверждение и завершился с кодом 102 при закрытом stdin.
SHA-256 входов до и после прогона совпал:

- CF: `9bd3b172f4fefd7199fdb49bd0f4ccb4b589fee6e2e98b71cf1742a80513c63e`.
- DT: `11937932ffaf0c1b888f9736cb052ad47a82b9890ddd81bb79f631ffdac2d133`.

## Причины отказа `infobase check` (Windows, 8.5.4.2028)

25.11.2026. Windows x64, клиент 1С 8.5.4.2028. Файловая цель — отдельная
копия тестовой ИБ с локальными учётными записями. Серверная — новая ИБ
в отдельном кластере 1С 8.5.4.2028 над PostgreSQL 17.11, заполненная DT этой копии.
Проверка Конфигуратора — `DESIGNER /GetConfigGenerationID /Out <private-log>`.
Сквозная проверка — `v8-runner --config <test-yaml> --json-message infobase check`.

- Свободная ИБ с правильным паролем: прямой Конфигуратор вернул 0 и токен. Неверный
  пароль на обеих целях: код 1, единственная строка «Пользователь ИБ не идентифицирован».
- Второй Конфигуратор с верным паролем: код 1, «Ошибка блокировки информационной базы
  для конфигурирования.» и «Возможно, информационная база уже открыта Конфигуратором.».
  У серверной ИБ следуют заголовок «С этой информационной базой уже работает конфигуратор:»
  и строка с полями «Компьютер», «Пользователь», «Сеанс», «Начат», «Приложение».
  Значения полей и реквизиты в квитанцию не включены.
- При неверном пароле и уже открытом Конфигураторе файловая цель показывает блокировку,
  серверная — отказ аутентификации. После закрытия Конфигуратора верные реквизиты снова
  дают токен. На Windows 8.3.27.2342 отдельная проба остановилась на лицензии с тем же
  кодом 1, поэтому этот код сам по себе причину не определяет.

Сквозной JSON на обеих целях вернул `credentials_rejected` при неверных реквизитах
(выход CLI 4) и `infobase_designer_busy` при работающем Конфигураторе
(выход CLI 3, верные реквизиты). Оба отказа дали пустой `data`; сведения о сеансе
в конверт не попали. Контрольные входы вернули `data.platform_version: "8.5.4.2028"`.
Первый успешный по данным платформы файловый вход один раз завершился
`runtime_failure` при удалении приватного каталога. Немедленный повтор и проверка
после снятия блокировки прошли с кодом 0. Этот сбой очистки не был классифицирован
как отказ входа.


### Очистка каталога после первой проверки файловой ИБ (Windows)

25.11.2026, Windows, 1С 8.5.4.2028. На свежей копии проверка с правильным
паролем один раз вернула `runtime_failure` из-за Win32 32 при удалении
приватного каталога. После выхода Конфигуратора каталог был пуст, но ещё
занят. При коротком бюджете ожидания один отказ завершился на 3,141 с.
Проверка удаления каждые 100 мс смогла убрать каталог через 19,281 с после
ответа CLI. До этого Windows возвращала код 32.

После введения бюджета ожидания до 30 с выполнены три независимые первые
проверки `v8-runner --config <test-yaml> --json-message infobase check` с
правильным паролем на трёх свежих файловых копиях. Все вернули код 0 и
`data.platform_version: "8.5.4.2028"`. Полное время CLI — 25,828; 22,672 и
22,750 с. По завершении каждого вызова в `work/temp` не осталось каталогов
пробы. Повторных вызовов CLI не было. Бинарник SHA-256
`05d3e8a8f20eff5a5f631393a67b9db8d75074173d895e79dc568447e7d02f2c`.

## Принадлежность соединения `rdbg` на macOS arm64 (#809)

25.11.2026, macOS 27.2.1 (26B131), `dbgs` 1С 8.3.27.2074 (x86_64 через
Rosetta), обычный пользователь. Для живого `dbgs` на `127.0.0.1`
`libproc` вернул открытый TCP-слушатель записанного PID. Вызов
`sysctlbyname("net.inet.tcp.pcblist_n")` из сборки раннера с подписью ad hoc
вернул только 24-байтные заголовок и конец таблицы, хотя слушатель был жив.
Контрольный вызов из поставляемого Apple Python видит запись того же
слушателя. Не следует принимать пустую таблицу за отсутствие чужих сокетов.

После TCP-подключения, до отправки HTTP-запроса, `proc_pidfdinfo` показал у
`dbgs` принятый сокет в состоянии `ESTABLISHED`. Обратная пара адресов и
портов совпала с подключением раннера. По этому соединению
`POST /e1crdbg/rdbg?cmd=getDbgTargets` с `Content-Type: application/xml` и
`Accept: application/json` вернул HTTP 400 с исключением
`virtual-resource-system`. После чтения тела принятый сокет оставался открыт
с тем же поколением TCP-записи.

На двух проектах с разными `workPath`, указывающих на один тестовый клон
файловой Sendbox, `debug-server start --owner-pid <PID>` запустил два
`dbgs` на разных портах. Повторные `debug-server status <session>` в своей
копии подтвердили те же PID и URL. Два цикла `attachDebugUI` /
`detachDebugUI` по URL из `status` первой копии получили HTTP 200,
при регистрации — `registered`. После выхода владельца первый `dbgs`
завершился, а другой `dbgs` занял прежний порт и ответил по `rdbg`.
Старый сеанс вернул `stale/process_gone` без адреса, а его `stop` оставил
новый слушатель и второй управляемый сервер работать.

### Замена приостановленного `dbgs` у живого владельца

25.11.2026, macOS 27.2.1 (26B131) arm64, `dbgs` 1С 8.3.27.2074 через
Rosetta. Два параллельных `debug-server start --ensure --owner-pid 65276`
в одной рабочей копии вернули процесс 65360 и порт 18000 в пределах 1,5 с.
После `SIGSTOP` у PID 65360 следующий вызов завершил прежний процесс и
вернул новый PID 65634 через 15,75 с. Владелец оставался жив. Порт 18000
освободился и подошёл новому процессу, а токен сеанса изменился. Второй
управляемый и отдельный внешний `dbgs` продолжили отвечать по `rdbg`.

## Принадлежность соединения `rdbg` на Linux (#813)

26.11.2026, Ubuntu 24.04.5 LTS x86_64, ядро 6.8.0-151-generic, `dbgs` 1С 8.3.27.2490.
Файловая ИБ — отдельная копия БСП 3.1. Команды раннера запускались с `--json-message`.

- Выпуск v8-runner 0.19.0 из `1384e890`: `debug-server start --owner-pid 332602` запустил PID
  332625 на `127.0.0.1:15696`. `ss` подтвердил слушателя, проба `rdbg` вернула HTTP 400 с
  исключением `virtual-resource-system`. `debug-server status <session>` вернул
  `unverified/listener_unverified` без адреса.
- Прямой запуск `dbgs --addr=127.0.0.1 --portRange=12000:12020 --notify=<file> --ownerPID=<pid>`
  записал `127.0.0.1:12000` в `--notify`. Для PID 328396 запись принятого соединения в
  `/proc/self/net/tcp` с inode 365707 соответствовала дескриптору процесса до запроса
  и после чтения полного HTTP 400 ответа `rdbg`.
- Сборка с исправлением: `debug-server start --owner-pid 339800` запустил PID 339805
  на `127.0.0.1:14160`. Два `debug-server status <session>` вернули `ready` с теми же PID,
  портом и `DefAlias`. Содержимое и время изменения записи сеанса совпали до и после обоих вызовов.
- После `kill -KILL 339805` вызов
  `dbgs --addr=127.0.0.1 --port=14160 --notify=foreign.notify --ownerPID=339800`
  поднял внешний PID 339839. Старый `debug-server status <session>` вернул
  `stale/process_gone` без адреса, а `debug-server stop <session>` — `nothing_to_stop`
  с `stale_record: true`. До и после старого `stop` вывод `ss -H -ltnp 'sport = :14160'`
  показал PID 339839, а `POST /e1crdbg/rdbg?cmd=getDbgTargets` с
  `Content-Type: application/xml` и `Accept: application/json` вернул HTTP 400
  с исключением `virtual-resource-system`.

## Снимок рабочей конфигурации без публикации (#794)

28.11.2026, Windows x64, 1С 8.5.4.2028. Две одноразовые файловые копии
одной исходной ИБ. `pull main --force --snapshot-only --publication-stdio STAGE`
через `ibcmd` и пакетный Конфигуратор дал те же четыре XML/BSL-файла по SHA-256.
С `ibcmd` совпали SHA-256 `1Cv8.1CD` до и после; при прогоне через Конфигуратор
размер остался 4 087 808 байт, изменились 24 273 байта. Метка владельца и
активная память обмена не изменились. Измерение фиксирует различие байтов,
причина изменения `1Cv8.1CD` не установлена.

На отдельной ИБ кластера той же версии с PostgreSQL 17.11 пакетный
`DESIGNER /DumpConfigToFiles` выгрузил шесть файлов. Когда Конфигуратор
этой ИБ был открыт с подтверждённым сеансом в RAS, та же команда вернула
код 1 и сообщение о блокировке конфигурирования, каталог выгрузки остался
пуст. После закрытия сеанса выгрузка снова успешна; контрольный BSL и ответ
`/GetConfigGenerationID` совпали с исходными. Это измерение относится к
блокировке на время пакетного вызова.

## Создание файловой ИБ из DT по пути с пробелами (#832)

29.11.2026, Windows x64, 1С 8.5.4.2028. На одноразовых целях команда
`v8-runner --config <yaml> --infobase origin --json-message infobase create --input <DT>`
использовала один DT с пробелами и кириллицей в имени. В `v0.19.2` оба
написания `File=Новая ИБ` и `File="Новая ИБ"` передали нормализованный путь
через `/IBConnectionString`. Конфигуратор ответил «Неопределена информационная
база», файл `1Cv8.1CD` не появился. Такой же отказ воспроизвёл прямой вызов
`1cv8 DESIGNER /IBConnectionString "File=<полный путь с пробелами>" /RestoreIB <DT>`
со строкой `File=` без кавычек вокруг её значения.

Кандидат `a6cfb3cc` передал простой файловый путь через `/F` отдельным
аргументом. Все четыре сочетания кавычек в `File=` с отсутствующим или
заранее созданным пустым каталогом завершились кодом 0 и дали `1Cv8.1CD`.
Превью не создало каталог. Повтор создания и отдельный вызов на копии уже
существующей тестовой ИБ завершились кодом 2 `invalid_argument` до запуска
платформы. Хеши файлов, метки владельца и входного DT совпали до и после.

Отдельные нативные прогоны `/F` и контроль `File=dest` в этой серии также
наблюдали прерывание `1cv8.exe` с Windows-кодом `0xE06D7363`. Они оставляли
частичный результат и запускались каждый на отдельной цели. Связь этого
прерывания с синтаксисом `File=` не установлена.

## Отказ лицензии при восстановлении DT на Windows

При создании новой файловой ИБ из DT через мастер Designer на Windows, платформа
ветки 8.3.27, пакетный Конфигуратор `/RestoreIB` вернул код 1. Журнал `/Out`
содержал UTF-8 BOM, одну строку и CRLF (176 байт):

> Не найдена лицензия. Не обнаружен ключ защиты программы или полученная программная лицензия!

Раннер при этом сообщил о частично созданной цели. Случай из журнала мастера,
без повторного запуска платформы. Точный номер сборки клиента в квитанции не указан.

## Повтор восстановления DT в той же папке на Windows

29.11.2026, Designer 0.9.16, v8-runner QA `85b943ed`. На 1С 8.3.27.2342 первоначальное
восстановление и один явный повтор в мастере вызвали Конфигуратор по одному разу и вернули
подтверждённый отказ лицензии. В целевом каталоге оставался только контрольный файл.
На 8.5.4.2028 тот же DT восстановился в тот же каталог одним вызовом. До первого открытия
выгрузка содержала `1Cv8.1CD`, `1Cv8snc.1CD`, журнал `1Cv8Log`, полнотекстовый индекс
`1Cv8FTxt` и служебные `.cfl`. DT и контрольный файл совпали побайтно с исходными.
Повтор для уже созданной базы отказал до запуска платформы, её SHA-256 сохранился.
SHA-256 квитанции `68a4e6db3844ad9ae503af7fb775fb6fb4d7e44b802a95907692fabe8b5e63b3`.

Отдельный контроль файловой системы без 1С, Windows 10.0.26300 / NTFS. При одинаковой
авторизации обычное создание файла и журнала унаследовало тестовые разрешения целевого
каталога. При переносе файлов из защищённой стадии внутри тома через
`SetFileInformationByHandle(FileRenameInfo)` их DACL сохранили доступ владельца и SYSTEM.
Проверены отсутствующая цель и существующая папка с дополнительным наследуемым разрешением.
DACL существующей папки остался побайтно тем же в SDDL, текущая учётная запись прочла файлы
во всех вариантах. Тест сравнивал DACL; доступ второй учётной записи не измерялся.

В том же синтетическом окружении `icacls <один перенесённый файл> /reset` восстановил
бинарный DACL, побайтно совпавший с файлом, созданным напрямую в той же папке.
Совпали семь наследованных ACE, включая правило запрета. Владелец, группа, родительский
DACL, содержимое файла и доступ текущей учётной записи сохранились. Подкаталоги, ошибки
при повторном назначении прав и запуск 1С этим контролем не проверялись.

## Проверка входа в файловую ИБ с пробелом в пути (#843)

30.11.2026, Windows x64, Конфигуратор 8.3.27.2490. Для трёх последовательных
вызовов `infobase check` выбрана одна копия БСП 3.1 в каталоге `Тестовая БСП`.
В профиле `origin` менялся только адрес. С официальным v8-runner 0.19.6 обе
формы, `File="<путь>"` и `File=<путь>;`, дали код выхода CLI 4
(`connection_failed`). Конфигуратор вернул 1 и записал в свой журнал
«Неопределена информационная база». С адресом `/F "<путь>"` CLI вернул 0,
`ok: true` и `data.platform_version = "8.3.27.2490"`.

При передаче пути отдельным аргументом после `/F` тот же Конфигуратор
подтвердил вход для всех трёх записей профиля. Каждый вызов вернул код 0,
`ok: true` и версию `8.3.27.2490`.

## Значение File с пробелами в /IBConnectionString (Windows, #851)

01.12.2026, Windows x64, 1С 8.5.1.1529. Создали пустую файловую ИБ в
каталоге с пробелами под `C:\tmp`. Передали адрес с `Locale=ru_RU`
в нативной командной строке Windows.

```text
1cv8.exe DESIGNER /DisableStartupDialogs /DisableStartupMessages /IBConnectionString "File=""C:\tmp\...\Test base"";Locale=ru_RU;" /DumpIB <DT> /Out <log>
1cv8c.exe ENTERPRISE /IBConnectionString "File=""C:\tmp\...\Test base"";Locale=ru_RU;" /DisableStartupMessages /DisableStartupDialogs /Out <log>
```

С наружными кавычками и без внутренних обе утилиты завершились с кодом 1.
Конфигуратор написал «Неопределена информационная база», тонкий клиент —
«Неверные или отсутствующие параметры соединения с информационной базой».
С внутренними удвоенными кавычками Конфигуратор создал DT и завершился с
кодом 0. Тонкий клиент оставался запущенным, а эксклюзивное открытие
`1Cv8.1CD` вернуло `ERROR_SHARING_VIOLATION` до завершения клиента.

## Числовой ход команды агента на Windows

02.12.2026, 1С 8.5.4.2028. Отдельная файловая копия синтетической конфигурации
с 1800 общими модулями. Агент Конфигуратора слушал loopback с отдельным ключом,
SSH-клиент сверял ключ и открывал shell без PTY.

```text
options set --show-prompt=no --output-format=json
common connect-ib
options set --notify-progress=yes
config load-config-from-files --dir=prepared
config update-db-cfg --dynamic-disable
config dump-config-to-files --dir=native-progress
options set --notify-progress-interval=0.1
config dump-config-to-files --dir=native-short
config dump-cfg --file=native.cf
```

Опцию агент принял. На применении он прислал два промежуточных массива до
итогового `success`. Через 0,672 с пришёл кадр с `body.percent: 0`, через 1,000 с
кадр с `body.percent: 100`, а итог пришёл через 1,109 с.

```json
[{"type":"progress","body":{"message":"Обработка структуры базы данных...","percent":0}}]
[{"type":"progress","body":{"message":"Построение индекса справки...","percent":100}}]
```

Полная загрузка заняла 4,375 с, обе выгрузки XML по 1,016 с, выгрузка CF
0,453 с. Все вернули `success` без числовых кадров, включая XML с интервалом
0,1 с. Наличие числовых уведомлений зависит от фактического ответа команды.
SHA-256 исходной ИБ до и после совпал. Агент завершился штатно.

## Порядок обмена и промежуточные замеры на Windows (#870)

### Один модуль

Для сравнимых операций целевая добавка к прямому запуску — большее из 3 с и 2% времени прямого запуска.
Отдельно учитываем превышения и перенос затрат в следующий вызов Git.
Windows 11, виртуальный диск SAS, файловые базы, Rust 1.100.1, `cargo build --release --locked`.
Каждый раз меняли один общий модуль в базе и проверяли результат `pull main`.
Медианы в секундах, n успешных повторов на вариант без прогрева. A — `781cc0a9`,
B — `24266643`, D — `e3cbd663`. Эти сборки ещё запрашивали прогноз `ibcmd`.
В первых четырёх строках прямой вызов и раннер использовали `ibcmd`.
В последних двух раннер использовал агента. Для холодной операции приведён
лучший сопоставимый прямой исполнитель с запуском, для живой — подключённый агент.

| Конфигурация | Платформа | Файлов | n | A | B | D | Прямой | Сверх бюджета B / D |
|---|---|---:|---:|---:|---:|---:|---|---|
| КА 2.6.2.72 | 8.3.27.2342 | 113 221 | 5 | 70,16 | 62,96 | 62,54 | ibcmd 22,42 | 37,53 / 37,12 |
| КА 2.6.2.72 | 8.5.1.1529 | 113 222 | 3 | 64,06 | 60,96 | — | ibcmd 21,80 | 36,16 / — |
| УНФ 3.0.14.187 | 8.5.1.1529 | 69 367 | 3 | 39,73 | 38,90 | — | ibcmd 13,23 | 22,67 / — |
| Бухгалтерия КЗ 3.0.75.1 | 8.5.1.1529 | 25 328 | 3 | 18,69 | 18,95 | 18,83 | ibcmd 5,91 | 10,04 / 9,91 |
| Бухгалтерия КЗ 3.0.75.1 | 8.5.4.2028, холодный | 25 328 | 5 | 8,51 | 8,77 | 7,97 | Конфигуратор 4,78 | 0,98 / 0,19 |
| Бухгалтерия КЗ 3.0.75.1 | 8.5.4.2028, живой | 25 328 | 5 | 4,52 | 4,89 | 4,80 | агент 2,34 | 0 / 0 |

Допустимая добавка в этих строках равна 3 с по #555. Превышения вычислены
до округления, прочерк означает отсутствие серии. Число полных перечней
сканера сократилось с двух до нуля. Бюджет выполнен только в живой сессии.
На КА 8.3.27.2342 медиана суммы `pull → status → push` без времени промежуточных
проверок Git составила 75,57 с для A, 73,59 с для B и 71,76 с для D.

### Удаление объекта по описи

Три повтора на вариант. На КА 8.3.27.2342 медианы A, B и D составили
339,03 с, 731,87 с и 538,17 с. Число перечней сократилось с трёх до одного.
На КЗ 8.5.4.2028 в живой сессии медианы составили 61,40 с, 148,74 с и
110,60 с при 35,70 с у подключённого агента. Превышение бюджета D составило
71,91 с. Сохранение совпавших файлов сократило время относительно B.
На обеих конфигурациях защищённый перенос остался медленнее A.

### Малая база без отдельного прогноза

На 8.3.27.2342 выполнена проверка последовательности
с 14 файлами. Без изменений `pull main` запросил только поколение. При изменении
общего модуля, модуля документа или справочника `ibcmd` выполнил один экспорт
между двумя запросами поколения. В отдельном контрольном `config export --base`
каждый раз получены XML и BSL. Их суммарный размер без учёта `ConfigDumpInfo.xml`
составил соответственно 1 516, 4 302 и 4 618 байт. В исходниках заменён только BSL. При удалении документа выполнены
попытка по описи и полный экспорт. Изменился один файл, удалены два, сохранены
11. Следующий `push main` пропущен. С посторонней правкой её отправка
подтверждена обратной выгрузкой. После объединения проверок признаков файла на
`f23ec280` повторены изменение общего модуля и удаление документа. Состав изменений
и результат последующего обмена сохранились.

### Один общий модуль без отдельного прогноза на КА 8.3.27.2342

Отдельная серия на КА 2.6.2.72, 113 221 файл. На одной описи и одном изменении
в базе чередовали D (`e3cbd663`), F (`f23ec280`) и прямой `ibcmd config export --base`
в пустой каталог. Между повторами восстанавливали индекс, исходники и память.
В конце проверили восстановление поколения и чистоту Git. Холодный запуск,
три повтора, секунды. Для сравнения использовать контроль D из этой же серии.

| Операция | Первый | Второй | Третий | Медиана |
|---|---:|---:|---:|---:|
| Прямой экспорт | 19,915 | 19,967 | 19,930 | 19,930 |
| `pull main` D | 57,944 | 58,013 | 57,683 | 57,944 |
| `pull main` F | 38,724 | 38,788 | 39,144 | 38,788 |
| `pull → status → push` D | 62,751 | 62,537 | 62,369 | 62,537 |
| `pull → status → push` F | 43,443 | 43,468 | 43,848 | 43,468 |

Время `pull` сократилось на 19,156 с (33,1%). В D медиана отдельного прогноза
составила 18,954 с. В F осталось три вызова платформы. Медиана двух запросов
поколения составила 14,925 с, экспорта 19,924 с. Вклад объединения проверок
в этом сравнении отдельно не измерен. Обе сборки обошлись без полных перечней
сканера, обе прочитали весь индекс набора. Повторной загрузки не было.
Время промежуточных проверок Git исключено из цикла. С ними медианы составили
65,024 и 45,993 с. Добавка F к прямому экспорту составила 18,858 с при бюджете
3 с. Превышение 15,858 с. SC-006 остаётся открытым.

## Встроенный веб-клиент автономного сервера на Mac

[#882](https://github.com/IngvarConsulting/v8-runner-rust/issues/882), macOS 27.2.1
на Apple Silicon, платформа 8.5.1.1529, `ibsrv` x86_64. На копии существующей
файловой ИБ при `--http-base=/` страница входа открылась по корню публикации.
Без отладки и Apache после входа веб-клиент показал начальную страницу
демонстрационного приложения с данными заказов. В одном из запусков прямой
шлюз ответил через 2,9 с, а HTTP отдал страницу только через 4,5 с.

При явной привязке HTTP, SSH и монитора к `127.0.0.1` команда
`lsof -nP -a -p <pid> -iTCP -sTCP:LISTEN` показала для этих трёх портов
только локальный IPv4. Регистрационный порт прямого шлюза и порт из его
диапазона слушали все интерфейсы IPv4 и IPv6. Настройки HTTP их не ограничивают.

## Проверка окна обслуживания на RAC 8.5.4.2028

17.12.2026. Windows, управляемый кластер 1С 8.5.4.2028 и PostgreSQL для 1С 17.11.
В новой базе без пользователей и на кластере без администраторов проверены
`sessions deny --jobs`, выгрузка CF, CFE и DT, `infobase restore --replace`
и `sessions allow`. Временный код передавался Конфигуратору через `/UC`.

`rac --version` вернул `8.5.4.2028`. В `rac help infobase` у `info` и `update`
нет ключей `--infobase-user` и `--infobase-pwd`. Чтение с `--get-data-version`
вернуло `data-version` из 64 шестнадцатеричных цифр. Запрет и открытие входа
с `--data-version` из последнего чтения прошли. После прерывания Конфигуратора
во время восстановления вход оставался закрытым. Повторное восстановление
под запретом и вход после его снятия прошли. Исходный запрет регламентных
заданий сохранился.

## Отмена полной загрузки через ibcmd на Windows (#717)

Windows, 1С 8.3.27.2342, файловая база, v8-runner 0.20.0
([6d77f02b](https://github.com/IngvarConsulting/v8-runner-rust/commit/6d77f02be3d45f6447e13e0b849d9b6544944aa6)).
В исходниках заменили маркер `B` на `A` в общем модуле. Запустили
`v8-runner --json-message push main --force` с `CREATE_NEW_PROCESS_GROUP`.
Во время `ibcmd infobase config import` один раз вызвали
`GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid раннера)` для группы раннера.

После сигнала процесс `ibcmd` продолжил работу и завершил импорт с кодом 0.
Раннер остановился перед применением и вернул `cancelled` с кодом выхода 4
и `applied: false`. В выгрузке рабочей конфигурации (`ibcmd config save`)
модуль совпал с новой версией `A`. В выгрузке конфигурации базы данных
(`ibcmd config save --db`) он совпал с исходной версией `B`. Оба файла CF
разобрали в XML через `ibcmd config export --file` и сравнили модули побайтно.

## Затраты раннера на КЗ и УНФ (#555)

19.12.2026, Windows, файловые базы, 1С 8.5.4.2028. Выпускная сборка v8-runner
0.20.0 из [2cacc35c](https://github.com/IngvarConsulting/v8-runner-rust/commit/2cacc35cf09c6579974e11fc5cfd14a6fb1a3072).
КЗ — Бухгалтерия для Казахстана 3.0.75.1, УНФ — Управление нашей фирмой
3.0.14.187. Для каждой конфигурации использовали отдельную базу из шаблона
со снятой поддержкой и заполненный проект DESIGNER под Git.

В бюджет уложились 10 из 16 сравнений. Четыре превышения пришлись на полный
`pull`, ещё два — на `pull` и `push` одного модуля на УНФ с новым агентом.

### Методика и результаты

Сравнивали полное время от запуска процесса до выхода по методике
[`scripts/bench`](../../scripts/bench/README.md). Для каждого сценария на каждой базе
последовательно выполняли три серии. В каждой серии был один прогрев и три
зачётных запуска. В расчётных сериях 24 прогрева и 72 зачётных запуска.
Сначала пакетный Конфигуратор, затем раннер с остановкой агента перед каждым запуском,
затем раннер с повторным использованием процесса агента. Время подготовки,
проверки и восстановления в замер не входит. Раннер работал с JSON-ответом,
`--verbose` и отладочной трассой. В командах обмена он выбрал агент Конфигуратора.
Проверили `kept` и `reused` в ответах. При полном `pull` живой агент сохранял
подключение между повторами. При обмене одним модулем освобождали подключение
для работы внешнего Конфигуратора. Время переподключения агента входит в замер.

В таблице указаны медианы в секундах. Добавка равна разности медиан раннера и
Конфигуратора. Предел по [#555](https://github.com/IngvarConsulting/v8-runner-rust/issues/555)
равен большему из двух значений — 3 с или 2 % времени Конфигуратора. Прочерк означает, что результат
в пределах бюджета. Разности вычислены до округления.

| База | Сценарий | Агент | Конфигуратор, с | Раннер, с | Добавка, с | Предел, с | Сверх предела, с |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| КЗ | Полный `pull` | новый | 35,90 | 51,69 | +15,79 | 3,00 | 12,79 |
| КЗ | Полный `pull` | живой | 35,90 | 41,41 | +5,51 | 3,00 | 2,51 |
| УНФ | Полный `pull` | новый | 101,87 | 159,90 | +58,03 | 3,00 | 55,03 |
| УНФ | Полный `pull` | живой | 101,87 | 121,74 | +19,87 | 3,00 | 16,87 |
| КЗ | `pull` модуля | новый | 4,68 | 5,96 | +1,28 | 3,00 | — |
| КЗ | `pull` модуля | живой | 4,68 | 3,92 | −0,76 | 3,00 | — |
| УНФ | `pull` модуля | новый | 11,74 | 15,69 | +3,95 | 3,00 | 0,95 |
| УНФ | `pull` модуля | живой | 11,74 | 12,45 | +0,71 | 3,00 | — |
| КЗ | `status` | агент остановлен | 6,16 | 3,75 | −2,41 | 3,00 | — |
| КЗ | `status` | агент запущен | 6,16 | 4,15 | −2,01 | 3,00 | — |
| УНФ | `status` | агент остановлен | 16,81 | 8,06 | −8,75 | 3,00 | — |
| УНФ | `status` | агент запущен | 16,81 | 8,14 | −8,66 | 3,00 | — |
| КЗ | `push` модуля | новый | 14,60 | 8,88 | −5,72 | 3,00 | — |
| КЗ | `push` модуля | живой | 14,60 | 6,86 | −7,74 | 3,00 | — |
| УНФ | `push` модуля | новый | 22,07 | 25,16 | +3,09 | 3,00 | 0,09 |
| УНФ | `push` модуля | живой | 22,07 | 22,00 | −0,07 | 3,00 | — |

### Полный `pull` (#692)

Конфигуратор выгружал в пустой каталог через `/DumpConfigToFiles`.
`pull main --force` заменял уже существующие исходники. Время включает публикацию.
Перед следующим запуском дожидались удаления резервного дерева.

В таблице этапы взяты из запуска с медианным полным временем. Последний столбец
показывает разброс трёх полных времён. Время команд платформы включает выгрузку
и чтение поколения. Подготовка снимка и проверка цели измерены от конца получения
перечня файлов до начала замены каталога. Это часть времени раннера, в которую
входят чтение и хеширование файлов, работа с описью и проверка старого дерева через
`git status`. Трасса не разделяет затраты этих операций.

| База | Агент | Всего, с | Команды платформы, с | Подготовка снимка и проверка, с | Замена каталога, с | Диапазон, с |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| КЗ | новый | 51,69 | 29,83 | 16,73 | 0,31 | 51,35–56,58 |
| КЗ | живой | 41,41 | 30,82 | 8,84 | 0,42 | 41,26–41,65 |
| УНФ | новый | 159,90 | 111,88 | 33,02 | 0,96 | 128,99–180,70 |
| УНФ | живой | 121,74 | 96,24 | 20,43 | 0,80 | 106,90–123,03 |

Во всех четырёх сравнениях полный `pull` превысил бюджет #555.
Основное время после выгрузки ушло на подготовку снимка и проверку перед
заменой. Сама замена каталога заняла менее секунды в каждом из четырёх
указанных запусков. Разброс на УНФ с новым агентом включает изменение времени
команд самой платформы от 97,87 до 141,82 с.

Для каждой выгрузки проверили относительные пути и SHA-256 всех файлов по
образцу соответствующего исполнителя. Отдельно сверили записи с версией в
`ConfigDumpInfo.xml` по идентификатору, имени и версии. На КЗ совпали 25 328
путей и 20 538 версий объектов, на УНФ — 69 367 путей и 57 409 версий.
Побайтовые различия между исполнителями ограничены цветами диаграмм.
Агент записал `auto` вместо `style:FormTextColor`, `style:FormBackColor` или
`#FFFFFF`. На КЗ это 24 значения в 3 макетах, на УНФ — 120 значений в 11 формах
и 3 макетах. Остальные файлы совпали побайтно.

### Изменение одного модуля и проверка состояния

- Для `pull main` меняли общий модуль в базе. Конфигуратор выполнял
  `/DumpConfigToFiles -update` по актуальной описи. Проверили метку, режим
  `INCREMENTAL` у раннера и неизменность остальных 25 327 и 69 366 файлов.
  На УНФ с новым агентом результат превысил бюджет на 0,95 с (#694).
  В медианном прогоне до первого запроса поколения прошло 6,07 с, выгрузка
  заняла 7,12 с, подготовка к переносу изменений — 1,94 с. С живым агентом
  те же этапы заняли 2,21, 7,72 и 1,93 с. Основная разница между режимами
  пришлась на начало работы с агентом.
- Обычный `status` проверяет локальные файлы. В обеих сериях число изменений
  равно нулю. Состояние агента означает условия запуска. Команда к нему не
  обращалась. Конфигуратор вернул пустой список через `-getChanges` по свежей
  описи. Так сравниваются два способа проверки согласованной пары базы и исходников.
- Для `push main` и `/LoadConfigFromFiles -partial` измеряли загрузку одного
  модуля с обновлением конфигурации БД. Проверили метку в базе контрольной
  выгрузкой. Раннер подтвердил загрузку одного файла и `applied=true`.
  В зачётных запусках раннера заменяли байты при сохранённых размере и
  времени изменения. При отдельном изменении только времени файла раннер
  пропустил загрузку на обеих базах (#447).

На УНФ `push` с новым агентом вышел за предел на 0,09 с.
В медианном прогоне анализ исходников занял 2,50 с, импорт — 5,50 с,
применение — 12,70 с. Запуск агента шёл параллельно с анализом.
До первого запроса поколения прошло 6,325 с при запуске нового агента и
2,983 с при повторном использовании. В этот интервал уже входит анализ.
На команды платформы в целом пришлось 18,23 и 18,45 с соответственно.
Основная разница между режимами возникла до импорта.
Превышение меньше разброса трёх прямых запусков Конфигуратора (21,56–22,11 с).
Трёх повторов в фиксированном порядке недостаточно для вывода об устойчивости
столь малого разрыва.

## Повторный полный pull без замены совпавшего дерева ([#692](https://github.com/IngvarConsulting/v8-runner-rust/issues/692))

Windows, 1С 8.3.27.2342, сборки release. Файловые базы из поставок
«Бухгалтерия для Казахстана» 3.0.75.1 (КЗ, 25 327 файлов) и
«Комплексная автоматизация» 2.6.2.72 (КА, 113 221 файл).
Сначала запускали `ibcmd infobase config export` в пустой каталог, затем
`v8-runner --verbose --json-message pull main --force` на той же базе
с `providers.pull: ibcmd`. Перед серией начальная выгрузка зафиксирована в Git.
Индекс между запусками не освежали.

### Где уходило время и что изменил пилот

В каждой серии одна пара для прогрева и три зачётных пары на каждой базе.
В таблице независимые медианы в секундах. Время хеширования входит в снимок,
время отдельных этапов нельзя суммировать для получения времени команды.

| Этап | КЗ до | КЗ пилот | КА до | КА пилот |
| --- | ---: | ---: | ---: | ---: |
| Прямой `ibcmd` | 27,583 | 26,686 | 139,028 | 147,840 |
| Полный `pull` | 46,614 | 36,092 | 203,759 | 168,414 |
| Два чтения поколения базы | 8,132 | 6,300 | 21,675 | 16,485 |
| Снимок выгрузки | 2,325 | 1,590 | 10,506 | 10,259 |
| В том числе хеширование выгрузки | 1,871 | 1,085 | 8,569 | 7,706 |
| Снимок исходников и сравнение | — | 1,251 | — | 5,108 |
| `git status` для учёта потерь | 7,178 | — | 28,179 | — |
| Замена каталога | 0,412 | — | 1,498 | — |
| Запись памяти | 0,561 | 0,357 | 2,889 | 2,010 |

После замены каталога Git при следующем полном `pull` заново проверял
25 327 записей индекса на КЗ и 113 221 на КА. В пилоте при совпадении путей
и хешей содержимого всех файлов каталог сохранялся. Проверка потерь и замена
не требовались. Разница медиан команд сократилась с 19,031 до 9,405 с на КЗ
и с 64,731 до 20,574 с на КА. Разницы рассчитаны до округления.
В обеих сериях превышен предел #555 — большее из 3 с и 2 % времени прямого
экспорта. Даже два чтения поколения занимали больше этого предела.

### Контроль итоговой сборки

На каждой базе проверили одну пару без отдельного прогрева. Все времена в секундах.

| База | Прямой `ibcmd` | Полный `pull` | Разница | Предел #555 | Экспорт внутри `pull` | Остальное время `pull` | Из него два чтения поколения |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| КЗ | 40,074 | 52,917 | 12,843 | 3,000 | 34,340 | 18,577 | 9,817 |
| КА | 245,461 | 259,775 | 14,314 | 4,909 | 195,965 | 63,810 | 28,655 |

Обе пары вышли за предел #555. На КА экспорт внутри раннера занял на 49,496 с
меньше прямого запуска. Поэтому разница между командами занижает время, которое
раннер потратил на остальные действия. Одна пара на базу не позволяет оценить
устойчивое ускорение относительно предыдущих серий.

На обеих базах сверили пути и SHA-256 всех файлов, а для `ConfigDumpInfo.xml` —
идентификатор, имя и версию каждой записи с версией (20 538 на КЗ, 95 462 на КА).
Полный `pull` сохранил каталог, размеры и времена файлов, не вызвал `git status`
и обновил память, опись и поколение. Совпавшая выгрузка получила отметку
`superseded` и была удалена в фоне. После ответа раннера до завершения уборки
прошло 3,326 с на КЗ и 16,076 с на КА.

На малой базе после изменения байта при прежних размере и времени файла
и добавления ещё одного файла сработала обычная замена с проверкой Git.
Раннер указал обе потери.

### Второе чтение поколения во время сравнения деревьев (#692)

На тех же базах и версии платформы повторили по одной паре с теми же командами.
После успешного экспорта встроенный полный `pull` через `ibcmd` начал запрашивать
поколение одновременно с подготовкой снимка выгрузки и сравнением исходников.
Решение о сохранении каталога принималось после завершения обеих операций.

| База | Прямой `ibcmd` | Полный `pull` | Разница | Предел #555 | Экспорт внутри `pull` | Остальное время `pull` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| КЗ | 42,331 | 38,514 | −3,817 | 3,000 | 29,409 | 9,105 |
| КА | 175,348 | 239,223 | 63,874 | 3,507 | 182,322 | 56,901 |

Время в секундах. Разницы рассчитаны до округления. КЗ уложилась в предел в этой
паре, КА его превысила. На КЗ экспорт внутри раннера был на 12,922 с быстрее
прямого, на КА — на 6,974 с медленнее. По одной паре нельзя отделить влияние
порядка запуска и прогрева от эффекта изменения.

| Время от завершения экспорта внутри `pull`, с | КЗ | КА |
| --- | ---: | ---: |
| Начало второго запроса в предыдущей паре | 8,688 | 35,077 |
| Начало второго запроса в новой паре | 0,016 | 0,010 |
| Завершение перечня файлов выгрузки | 0,640 | 3,781 |
| Завершение второго запроса | 5,017 | 15,284 |
| Решение сохранить исходники | 5,035 | 40,265 |

В обеих трассах перечень файлов выгрузки завершился во время запроса поколения.
На КА после ответа платформы до решения сохранить каталог прошло ещё 24,981 с.
Сверили состав, содержимое и времена файлов, индекс Git и версии объектов.
Память, опись и поколение обновились. Проверка потерь в Git и замена каталога
не потребовались. На малой базе повторно подтверждена замена с двумя потерями
при изменённом байте и дополнительном файле.

## Вход в информационную базу и повтор выгрузки (#914)

Windows, файловая база, 1С 8.3.27.2342 и 8.5.4.2028.

На обеих версиях при неверном пароле `ibcmd config export --base` и
`ibcmd config export status` завершились с кодом −1. В `v8-runner pull main`
с сохранённой описью было по одному вызову каждой команды и ни одной полной
выгрузки. После удаления константы `export --base` также вернул −1, но
`export status` завершился с кодом 0 и результатом `modified: all`.
Раннер выполнил одну полную выгрузку и завершился с кодом 0.

В `v8-runner pull main --force` проверили обычный вход, кириллицу с пробелами
и три варианта с кавычками — в имени, в пароле и в обоих полях.

| Платформа | Исполнитель | Успешный вход | Неверный пароль | Ограниченная роль |
| --- | --- | --- | --- | --- |
| Обе версии | `ibcmd` | 5 из 5 | Отказ | Выгрузка успешна |
| 8.5.4.2028 | Конфигуратор | 5 из 5 | Отказ | Отказ |
| 8.5.4.2028 | Агент | 5 из 5 | Отказ при входе | Соединение прервано |
| 8.3.27.2342 | Конфигуратор | 5 из 5 | Отказ при входе | Недостаточно прав доступа |
| 8.3.27.2342 | Агент | 5 из 5 | Отказ при входе | `AdministrationAccessRightRequired` |

В Конфигураторе 8.5.4.2028 прямой вызов `/GetConfigGenerationID`
с удвоением внутренних кавычек в значениях `/N` и `/P` прошёл во всех трёх
вариантах с кавычками. При стандартном экранировании аргументов Windows
успешных вызовов в этих трёх вариантах не было.

## Выживание процесса во вложенных Windows Job (#704)

Windows 11 Pro 26H2 x64, сборка 26300.10251, обычные права без повышения.
В [замере #704](https://github.com/IngvarConsulting/v8-runner-rust/issues/704)
запускали только тестовые процессы через Win32, без 1С и без запуска раннера.

Контроллер вне Job назначал приостановленного родителя сначала во внешний,
затем во внутренний Job. Проверял флаги и членство на обоих уровнях.
Только контроллер держал дескрипторы Job. Родитель вызывал `CreateProcessW`
с параметрами скрытого запуска из `src/platform/service.rs`. Для каждого
сочетания провели два опыта на отдельных парах Job, всего 24 опыта.
При успешном создании потомка проверили оба порядка закрытия.
Членство потомка проверяли через `IsProcessInJob` до закрытия.
После выхода родителя и после каждого закрытия проверяли состояние процесса
по дескриптору и ждали ответа от живого потомка.

В таблице K означает `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, B означает
`JOB_OBJECT_LIMIT_BREAKAWAY_OK`. В последних двух столбцах указаны результат
`CreateProcessW`, членство потомка и его состояние после закрытия внешнего
Job первым. Код 5 получен через Win32 при отказе в создании процесса.

| Внешний Job | Внутренний Job | Без запроса отделения | С `CREATE_BREAKAWAY_FROM_JOB` |
| --- | --- | --- | --- |
| K | B | Успех, оба, завершён | Успех, только внешний, завершён |
| K | K | Успех, оба, завершён | Отказ 5, потомка нет |
| K | Без флагов | Успех, оба, завершён | Отказ 5, потомка нет |
| K + B | B | Успех, оба, завершён | Успех, вне обоих, жив |
| K + B | K | Успех, оба, завершён | Отказ 5, потомка нет |
| K + B | Без флагов | Успех, оба, завершён | Отказ 5, потомка нет |

Все 16 созданных потомков пережили выход родителя. Когда первым закрывали
внутренний Job, на этом шаге завершались только его участники при флаге K.
В обоих порядках закрытие двух Job пережил только потомок, который запросил
отделение при B на обоих уровнях.

Во всех 24 опытах `QueryInformationJobObject(NULL, JobObjectExtendedLimitInformation, …)`
у родителя вернул флаги внутреннего Job. Смена внешнего K на K + B не меняла
ответ. Через этот запрос без дескриптора внешнего Job его флаги узнать
не удалось. Контроллер с дескриптором прочитал их во всех случаях.

При внутреннем B и внешнем K без B создание с запросом отделения успешно.
Потомок вышел только из внутреннего Job. Успех вызова не подтверждает
выход из всей цепочки. Это согласуется с описанием
[вложенных Job](https://learn.microsoft.com/en-us/windows/win32/procthread/nested-jobs)
и [QueryInformationJobObject](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-queryinformationjobobject).

## Одно обновление для двух поставок (#465)

22.12.2026, Windows, 1С 8.5.4.2028. В файловой базе на тестовой конфигурации
с заполненным поставщиком подготовлены три версии с одними и теми же UUID.
Для каждой из первых двух применённых версий отдельный вызов
`/CreateDistributionFiles -cffile` создал файл поставки.

На применённой версии 1.0.0.3 Конфигуратор создал одно обновление отдельным вызовом
`/CreateDistributionFiles -cfufile v3.cfu -f v1.cf -f v2.cf`. В том же запуске
`-cffile` не требуется. Порядок и границы путей с пробелами сохранены.

Две новые базы получили соответствующую поставку через `/LoadCfg` с применением.
Один и тот же CFU через `/UpdateCfg` с настройками объединения и последующим
применением обновил конфигурацию БД с 1.0.0.1 и с 1.0.0.2 до 1.0.0.3.
Версии проверены по `Configuration.xml` из сохранённых снимков `ibcmd config save --db`.
При неприменённых изменениях создание поставки отклонено. Прямой вызов и повтор
через `dist` дали одинаковые результаты.

## Смешанный список объектов хранилища (#903)

Windows, Конфигуратор 8.5.4.2028, два пользователя. По одному прогону для
локального каталога, TCP и HTTP. Серверы работали на той же машине.
Перед каждым опытом с тремя объектами константа свободна, общий модуль
захвачен вызывающим пользователем, справочник — вторым. Вне списка
вызывающий пользователь удерживает параметр сеанса. В XML для каждого
объекта задано `includeChildObjects="false"`.

Каждая строка — отдельный запуск Конфигуратора с адресом и реквизитами
хранилища. В таблице указаны суффиксы ключа `/ConfigurationRepository`.
До и после запуска, включая отказ, список проверен через `repo locks`
по UUID и владельцу. Для всех трёх способов доступа результаты совпали.

| Действие | Код выхода | Что изменилось |
| --- | --- | --- |
| `Lock -objects` только для чужого справочника | 1 | Захваты сохранились |
| `Lock -objects` для трёх объектов | 1 | Пользователь получил константу, сохранил модуль |
| `Unlock -objects` без правок | 0 | Освободился только модуль |
| `Unlock -objects` после правки модуля, без `-force` | 1 | Сохранились все захваты и содержимое модуля |
| `Commit -objects … -comment …` после этой правки | 0 | Освободился модуль, в новую версию вошёл только он |

Справочник и контрольный параметр сеанса остались у прежних владельцев.
Общий код завершения не показывает результат для каждого объекта.

Для проверки правки модуль выгружен через `/DumpConfigToFiles` в отдельных
запусках до и после отказа. Байты совпали. Отчёты `/ConfigurationRepositoryReport`
подтвердили, что после отмены осталась одна исходная версия. После помещения
появилась версия 2 с указанным комментарием, автором и одним изменённым модулем.
Снятие захвата само по себе не подтверждает помещение изменений.

## Подключение и отключение хранилища (#903)

Windows, 1С 8.5.4.2028. Для локального каталога, TCP и HTTP выполнены
отдельные серии с одной тестовой конфигурацией и двумя пользователями.
Серверы работали на машине клиента. Пустые файловые базы созданы через
`ibcmd infobase create`. В подготовленные базы перед подключением загружена
и применена тестовая конфигурация.

После `/ConfigurationRepositoryBindCfg` и `/ConfigurationRepositoryUnbindCfg`
проверялись три разных результата.

- Наличие тестового модуля проверялось повторным открытием Конфигуратора
  и выгрузкой через `/DumpConfigToFiles`.
- Для проверки привязки ИБ на **одноразовой копии закрытой базы** выполнялся
  полный импорт тестовой конфигурации через `ibcmd`. На свободной контрольной
  базе он прошёл, на подключённой платформа отказала. Успешный импорт меняет копию.
- Для проверки привязки пользователя выполнялось подключение другой подготовленной
  ИБ с теми же реквизитами без `-forceBindAlreadyBindedUser`. При успехе эта
  проверка сама занимает пользователя. Обе пробы относятся только к стенду.

| Вызов Конфигуратора | Локальный каталог | TCP и HTTP |
| --- | --- | --- |
| Подключить пустую ИБ | Код 0, в выгрузке есть тестовый модуль | Код 1, в выгрузке нет тестового модуля, ИБ и пользователь уже привязаны |
| Подключить другую пустую ИБ с `-forceReplaceCfg` при свободном пользователе | Код 0, в выгрузке есть тестовый модуль | Код 1, те же последствия частичного подключения |
| Подключить непустую ИБ без замены | Код 1, ИБ осталась свободной | То же |
| Подключить подготовленную ИБ с `-forceReplaceCfg` при свободном пользователе | Код 0, пользователь занят | То же |
| Подключить другую подготовленную ИБ при занятом пользователе | Код 1, вторая ИБ осталась свободной | То же |

После каждого частичного подключения обычное отключение с верными реквизитами
освободило ИБ и пользователя. Подключение подготовленной базы затем прошло.
Отказ подключения сам по себе не показывает, возникла ли привязка.

Отключение проверялось без `-force`. На всех трёх способах доступа результаты совпали.

- Без захватов с верными реквизитами код 0. ИБ и пользователь освободились.
- С захватом без правок код 0. Обе привязки сняты, но захват остался. До и после
  отключения и после подключения другой базы `repo locks` показал те же UUID,
  владельца и время захвата. Отдельная отмена захвата из новой базы прошла.
- С изменённым захваченным модулем код 1. Привязки и захват сохранились.
  Выгрузки модуля до и после отказа совпали побайтно.
- С явно неверным паролем без захватов код 1. Привязки сохранились.
  Повтор с верными реквизитами освободил обе стороны.

## Вход в файловую базу при запрете сеансов (#746)

Windows, платформа 8.5.4.2028. В двух одноразовых файловых базах одна и та же
конфигурация. В проекте по очереди выбирали `providers.download: designer`
и `providers.download: agent`. Для каждого запуска использовали новый выходной файл.
Команда — `v8-runner --json-message --infobase trial download --output result.cf`.
В агентском варианте перед каждой попыткой проверяли отсутствие агента этой базы,
после попытки выполняли `agent stop` и снова проверяли `agent status`.

| Условие нового входа | Конфигуратор | Управляемый агент |
| --- | --- | --- |
| До установки запрета, без кода | CF получен | CF получен |
| Действует запрет, код не задан | Отказ | Отказ |
| Действует запрет, верный `infobases.trial.unlock-code` | CF получен | CF получен |
| Действует запрет, неверный код | Отказ | Отказ |
| Повтор без кода | Отказ | Отказ |

На всех восьми шагах под запретом `1Cv8.cdn` оставался неизменным, срок запрета
не истёк. При отказах выходной файл не появился. Подсказка о настройке была только
при действующем запрете без кода. Проверка через прямой вызов Конфигуратора
с `/GetConfigGenerationID` до запрета и под запретом с верным `/UC` дала одно поколение.

### Проверка на 8.3.27.2342

На Windows с v8-runner 0.20.2 и 1С 8.3.27.2342 повторили пять условий входа
из таблицы для Конфигуратора и управляемого агента. Выполняли команду
`v8-runner --json-message --infobase trial download main --output result.cf`.
Для каждой попытки выбирали новый выходной файл. В серии с управляемым
агентом каждый раз запускали новый процесс.

Все 10 результатов совпали с таблицей. Запрет оставался в силе на протяжении
всех восьми попыток входа после его установки. Подсказка об `unlock-code`
появилась только при действующем запрете без кода. В проверенных ответах
и журналах раннера значений кодов не обнаружили.

## Кэш кластерной базы при смене адреса (#738)

Windows, 1С 8.5.4.2028, Postgres Pro для 1С 17.11. Одну тестовую ИБ
открывали через `/S` по двум адресам одного сервера. Меняли только запись
имени узла (числовой адрес или имя), порт и имя базы оставались прежними.
UUID базы сверяли по `rac infobase summary list`. После выхода из каждого
процесса проверяли записи в `1cv8u.pfl` и каталоги профиля 1С.

| Успешные запуски | Наблюдение |
| --- | --- |
| Конфигуратор, первый адрес, загрузка конфигурации | В профиле появилась пара `Srvr="<узел>:<порт>";Ref="<база>";` и UUID A. Каталоги A появились и в Local, и в Roaming. |
| Управляемый клиент, первый адрес дважды | Сохранилась привязка к A. |
| Управляемый клиент, второй адрес дважды | Появилась вторая пара с UUID B и свои каталоги B. Пара с A сохранилась. |
| Клиент снова по первому адресу, затем Конфигуратор по второму | Обе пары сохранились без новых UUID для этой ИБ. |

Ни A, ни B не совпали с UUID базы в кластере. Содержимое `ibases.v8i`
не изменилось. В Local внутри обоих каталогов появился `vrs-cache/cache.1CD`
во вложенном каталоге. В Local также наблюдался `dbg.pfl`,
в Roaming — `1cv8.pfl` и `1cv8cmn.pfl`. По одному UUID базы из кластера
нельзя перечислить эти каталоги. Для поиска по профилю важны оба адреса.

При одном незавершённом запуске клиента файл `vrs-cache/cache.1CD` уже
появился. Его наличие само по себе не подтверждает успешный запуск.

Кэши не очищали. Восстановление файлов после удаления и поведение при
открытом сеансе в этом замере не проверялись.

## Повторное открытие файловой базы после очистки кэша (#738)

Windows, 1С 8.5.4.2028. Управляемый клиент открыл новую файловую ИБ
через `/F` и завершился успешно. После выхода клиента перенесли в отдельный
профиль для раннера только два новых каталога этой базы из Local и Roaming.
Связь с базой проверили по `1cv8u.pfl`.

1. `v8-runner cache clean` показал `vrs-cache` и `gen-cache`. Содержимое файлов
   осталось прежним.
2. `v8-runner cache clean --apply` удалил оба каталога. Повторный просмотр
   показал нулевой объём. Все три файла `*.pfl` побайтно совпали с исходными.
3. Вернули каталоги базы с сохранёнными настройками в профиль клиента.
   Перед повторным запуском кэша в них не было. Клиент снова успешно открыл
   ту же ИБ. UUID сохранился, появились `gen-cache` и непустой
   `vrs-cache/cache.1CD`.
