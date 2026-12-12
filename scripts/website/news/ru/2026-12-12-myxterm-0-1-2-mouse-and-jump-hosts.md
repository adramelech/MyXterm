---
title: MyXterm 0.1.2: мышь в mc и vim, цепочки jump-хостов сохраняются
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: В MyXterm 0.1.2 мышь работает в mc, htop, vim и tmux, jump-хосты из ~/.ssh/config сохраняются, исправлено то, о чём писали после 0.1.0.
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) опубликован на GitHub. В нём исправлено то, о чём сообщали пользователи после [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). Спасибо всем, кто написал, и пользователю, приславшему исправление для [#196](https://github.com/adramelech/MyXterm/issues/196) вместе с тестами.

## Добавлено

- **Мышь в программах терминала.** Midnight Commander, htop, vim с `mouse=a` и tmux теперь получают клики, перетаскивание и колесо, когда запрашивают мышь ([#220](https://github.com/adramelech/MyXterm/issues/220)). Удерживайте **Shift**, чтобы выделить текст или прокрутить назад, как раньше. Проверено вручную в Windows 11, Linux и macOS.
- **Окно запоминает свой размер и положение** и открывается развёрнутым или в полноэкранном режиме, если было таким ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **Сессии RDP и VNC в импорте из MobaXterm**: с хостом, портом, именем пользователя (RDP), папкой и комментарием. Сессии за шлюзом SSH или RD Gateway пропускаются с указанием причины. Пароли по-прежнему никогда не импортируются.

## Исправлено

- Хосты из `~/.ssh/config` обходили свой jump-хост, если он был задан через `ProxyCommand`, в блоке с подстановочными знаками вроде `Host *.lab` или в блоке `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)). Теперь каждый хост разбирается так же, как это делает `ssh`. Хост, маршрут которого MyXterm не может определить с уверенностью, не импортируется, а уведомление называет его.
- Панель Files не следовала за папкой терминала, если оболочка не сообщает её через OSC 7, как в стандартном bash ([#207](https://github.com/adramelech/MyXterm/issues/207)). На серверах Linux она теперь спрашивает сервер по отдельному каналу, когда вы нажимаете Enter; в ваш терминал ничего не вводится.
- Сессии MobaXterm с сохранёнными учётными данными импортировались с именем пользователя `[admin]`; теперь это `admin`.
- Отказ во входе теперь называет методы, которые предлагал сервер ([#208](https://github.com/adramelech/MyXterm/issues/208)); описанный там сбой всё ещё изучается.
- Настройки и другие служебные страницы прокручиваются, если они выше окна ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- На маленьких или масштабированных экранах заголовок первого окна оказывался выше края экрана ([#221](https://github.com/adramelech/MyXterm/issues/221)). Теперь окно помещается.
- Часть текста на странице Tunnels была чёрной в темах Dark и High contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- Вкладка SSH на системном OpenSSH могла завершаться с ошибкой «too long for Unix domain socket» ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- RDP к Windows Server с лицензированием удалённых рабочих столов завершался ошибкой «invalid securityHeaderFlags» ([#199](https://github.com/adramelech/MyXterm/pull/199)). Проверено вручную на таком сервере.
- Пакет Microsoft Store теперь соответствует политике виртуализации Store ([#209](https://github.com/adramelech/MyXterm/pull/209)), поэтому ему нужна Windows 11. В Windows 10 используйте пакет .msi, zip или winget.
- Ввод в COM-порт в Windows зависал, пока порт ждал данных ([#217](https://github.com/adramelech/MyXterm/issues/217)).
- Закрытие окна кнопкой X теперь завершает журналы сессий, как Quit.

В [примечаниях к релизу](/docs/changelog#v0.1.2) есть все записи, включая обновление безопасности кода подписи P-521.

## Что ещё не проверено

- Последовательный порт в Windows, исправление сокета и вписывание окна на маленьких экранах: только автоматические тесты.
- Выделение через Shift+перетаскивание в mc, htop, vim и tmux: только автоматические тесты.
- Размер и положение окна: проверено вручную в macOS, а развёрнутое окно — в Linux; в Windows нет.
- Оба импорта: проверены вручную на тестовых файлах, но не через настоящий jump-хост.
- Follow terminal folder: на Check Point пока нет.
- Цвета страницы Tunnels: в Linux проверены не полностью.
- Пакет Store: пока не устанавливался из Store.

## Обновление

Скачайте 0.1.2 на [странице загрузки](/download). Сверяйте каждый загруженный файл с `SHA256SUMS` ([как это сделать](/articles/is-myxterm-safe-to-install)).

Что-то всё ещё не так или чего-то не хватает? Начните обсуждение в [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) или [создайте задачу (issue)](https://github.com/adramelech/MyXterm/issues). Обычно мы отвечаем в течение нескольких часов, самое позднее — через несколько дней.
