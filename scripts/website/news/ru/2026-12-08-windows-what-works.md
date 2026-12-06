---
title: "MyXterm в Windows: что работает сегодня"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0 в Windows 10 и 11: MSI, переносимый zip или Scoop, вкладки PowerShell и WSL, SSH и SFTP, RDP во вкладке и что ещё не проверено.
image: assets/os/windows-hosts-dark.png
image_alt: Страница Hosts в Windows 11 с сохранёнными сессиями с метками PROD, STG и LAB, тёмная тема.
image_caption: Windows 11, 6 декабря 2026 года. Демонстрационные хосты с адресами для документации.
source: 4dff40453313
---

MyXterm 0.1.0 работает в Windows 10 и 11 на ПК с x64. Это краткая версия: что работает, как установить и что мы ещё не проверяли. Всё подробно, от вкладок WSL до COM-портов, — в новом руководстве [MyXterm в Windows](/articles/myxterm-on-windows).

## Установка

- **Установщик:** `.msi` ставится для всех пользователей в `C:\Program Files\MyXterm` и обновляется поверх установленной версии. Для тихой установки: `msiexec /i <file>.msi /qn`.
- **Переносимая версия:** `.zip` не требует ни установщика, ни прав администратора. Сессии, настройки и доверенные хосты хранятся в папке `data` рядом с `myxterm.exe`, поэтому программа работает и с флешки.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, затем `scoop install myxterm/myxterm`.
- **Microsoft Store:** отправлено 4 декабря и всё ещё проходит сертификацию.

Файлы для Windows пока не подписаны, поэтому SmartScreen показывает «Система Windows защитила ваш компьютер» (Windows protected your PC). Сверьте файл с `SHA256SUMS`, затем нажмите **Подробнее** (More info) и **Выполнить в любом случае** (Run anyway). Все файлы лежат на [странице загрузки](/download-windows).

## Что работает

- **Локальные вкладки:** по умолчанию PowerShell 7 или Windows PowerShell; cmd, Git Bash, MSYS2, Cygwin и каждый дистрибутив WSL — в списке оболочек.
- **SSH:** по умолчанию встроенный движок, потому что клиент OpenSSH из Windows не умеет делить одно соединение между панелями; системный OpenSSH можно выбрать для отдельной сессии. Ключи хостов проверяются при первом подключении и хранятся в том же файле `known_hosts`, что и у OpenSSH.
- **Files и Commander:** SFTP рядом с терминалом через то же соединение и копирование в двух панелях между ПК и сервером.
- **Удалённый рабочий стол** во вкладке или, если вы предпочитаете, в «Подключении к удалённому рабочему столу». Serial-консоли на COM-портах.
- **Пароли** в Диспетчере учётных данных Windows, а не в файле.
- **Сочетания клавиш** с Ctrl+Shift, как в Windows Terminal. Символы AltGr, такие как @ и {, в терминалах работают.

Релиз-кандидат 5 проверили вручную в Windows 11 Enterprise 24H2: установщик, вкладки PowerShell и cmd, разделение на панели, SSH с ключом, SFTP, проброс порта и SOCKS-прокси. Эти скриншоты сняты в Windows 11 6 декабря, SSH шёл на тот же ПК:

![Две панели PowerShell в одной вкладке, каждая помечена LOCAL](/assets/os/windows-terminal-split-dark.png)
![Карточка нового ключа хоста с отпечатком SHA256 и кнопками Trust and save, Trust once и Cancel](/assets/os/windows-hostkey-dark.png)
![Терминал SSH с панелью Files (SFTP) рядом](/assets/os/windows-files-dark.png)
![Commander: этот ПК и сервер рядом, копирование с проверкой](/assets/os/windows-commander-dark.png)
![При закрытии вкладки PROD сначала спрашивают подтверждение](/assets/os/windows-prod-strip-dark.png)

## Известные ограничения

- Подписи кода пока нет, и нет сборки для ARM64.
- Вручную в Windows пока не проверено: сессия удалённого рабочего стола из Windows на другой компьютер, serial с настоящим адаптером, X11-перенаправление, масштаб экрана 125 % и 150 % и обновление изнутри приложения.
- Сочетания с Shift и клавишей пунктуации рассчитаны на раскладку US: в немецкой раскладке Ctrl+Shift+, не открывает настройки.

## Расскажите нам

Нашли проблему или у вас на ПК что-то работает иначе? Начните [обсуждение на GitHub](https://github.com/adramelech/MyXterm/discussions) или откройте [задачу (issue)](https://github.com/adramelech/MyXterm/issues). Большинство исправлений выходит в течение нескольких часов или дней.
