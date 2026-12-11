---
title: О чём пользователи попросили в первую неделю
slug: first-week-user-requests
publish: 2026-12-12
kind: announcement
summary: Мышь в mc и vim, jump-хосты из ~/.ssh/config, окно, которое помнит своё место: о чём сообщили после 0.1.0 и что с каждым пунктом сейчас.
source: 066e0f1c8a74
---

За неделю после выхода [0.1.0](/news/myxterm-0-1-0) и [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar) пользователи открывали задачи (issues) на GitHub и оставляли комментарии под публикациями о запуске. Спасибо всем, кто написал, и особенно тем, кто приложил шаги воспроизведения, снимки экрана, а в одном случае — готовое исправление с тестами. Ниже — положение дел на 11 декабря 2026 г.

## Исправлено, войдёт в 0.1.2

Эти исправления написаны и проходят проверку перед следующим релизом, 0.1.2; они собраны в [одном pull request](https://github.com/adramelech/MyXterm/pull/232). **Версия 0.1.2 ещё не вышла.** Большинство исправлений пока проверены автоматическими тестами, а не вручную в каждой ОС; ручная проверка в Windows, Linux и macOS пройдёт до релиза.

| Сообщение | Что меняется в 0.1.2 |
|---|---|
| Мышь не работает в Midnight Commander, htop, vim и tmux по SSH ([#220](https://github.com/adramelech/MyXterm/issues/220)) | Щелчки, перетаскивание и колесо доходят до программ, которые запрашивают мышь. Чтобы выделить текст, как раньше, удерживайте Shift. |
| Хост с `ProxyCommand` в `~/.ssh/config` подключался напрямую, в обход jump-хоста ([#205](https://github.com/adramelech/MyXterm/issues/205)) | Хосты разбираются так же, как это делает `ssh`; хост с неясным маршрутом не импортируется, и MyXterm называет его, но никогда не импортирует без jump-хоста. |
| Панель Files не следовала за `cd` ([#207](https://github.com/adramelech/MyXterm/issues/207)) | На Linux-серверах она следует за папкой терминала без какой-либо настройки оболочки. |
| Сессии, импортированные из MobaXterm, не могли войти ([#208](https://github.com/adramelech/MyXterm/issues/208)) | Пользователь сохранённых учётных данных вида `[admin]` импортируется как `admin`. Ещё одну ошибку входа на одном сервере мы пока разбираем. |
| Settings и другие служебные страницы не прокручивались ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)) | Теперь они прокручиваются, если не помещаются в окно. |
| Окно не запоминало размер и положение ([#212](https://github.com/adramelech/MyXterm/issues/212)); на маленьких экранах или при масштабировании его заголовок оказывался вне досягаемости ([#221](https://github.com/adramelech/MyXterm/issues/221)) | Размер, положение и развёрнутое состояние запоминаются, а первое окно помещается на экран. |
| Нечитаемый текст на странице Tunnels в темах Dark и High Contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)) | Текст следует теме оформления. |
| SSH-вкладка завершается с ошибкой «too long for Unix domain socket» ([#196](https://github.com/adramelech/MyXterm/issues/196)) | Исправлено патчем и тестами от автора сообщения; уже влито. |
| RDP к серверу Windows с лицензированием удалённых рабочих столов не подключается | Вкладка RDP отвечает на запросы сервера во время лицензирования ([#199](https://github.com/adramelech/MyXterm/pull/199)). С таким сервером ещё не проверено. |

Кроме того, в 0.1.2 импорт из MobaXterm переносит и сессии RDP и VNC.

## Ждём подробностей

Serial-консоли зависают на скоростях 115200 и 1,5 Мбод в Windows ([#217](https://github.com/adramelech/MyXterm/issues/217)). Мы попросили назвать чип USB-serial-адаптера, версию Windows и что именно перестаёт работать.

## В планах

В [дорожной карте](/roadmap#feedback), пока без сроков:

- Переназначение сочетаний клавиш в Settings и передача Ctrl+PgUp / Ctrl+PgDn в vim вместо переключения вкладок ([#201](https://github.com/adramelech/MyXterm/issues/201)).
- Панель истории команд с фильтром, где двойной щелчок вставляет команду ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Выбор шрифтов терминала и интерфейса ([#212](https://github.com/adramelech/MyXterm/issues/212)) и размер шрифта терминала по умолчанию ([#225](https://github.com/adramelech/MyXterm/issues/225)).
- Перемещение вкладок перетаскиванием и с клавиатуры ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- Тип терминала для каждой сессии, например `vt100` для старого сетевого оборудования ([#220](https://github.com/adramelech/MyXterm/issues/220)).
- Текст из буфера обмена в окне подтверждения многострочной вставки ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Закрытие активных сессий без вопроса, кроме сессий PROD ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Свой порядок сохранённых сессий перетаскиванием ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- Из комментариев: общая папка или файл сессий для команды, XMODEM и YMODEM для serial-консолей в дополнение к уже имеющемуся ZMODEM, а также сниппеты и макросы.

WinGet ([#215](https://github.com/adramelech/MyXterm/issues/215)) в работе: пакет отправлен и ждёт модератора WinGet.

## Напишите нам

Нашли что-то ещё? [Создайте задачу (issue)](https://github.com/adramelech/MyXterm/issues) или начните обсуждение в [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). Обычно исправления выходят в течение нескольких часов или дней.
