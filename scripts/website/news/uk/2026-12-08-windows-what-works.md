---
title: "Безкоштовний SSH-клієнт для Windows"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0 — безкоштовний SSH-клієнт із SFTP для Windows 10 і 11: MSI, zip або Scoop, вкладки PowerShell і WSL, RDP та що ще не протестовано.
image: assets/os/windows-hosts-dark.png
image_alt: Сторінка Hosts у Windows 11 зі збереженими сесіями з мітками PROD, STG і LAB, темна тема.
image_caption: Windows 11, 6 грудня 2026 року. Демонстраційні хости на адресах для документації.
source: 992893afddf9
---

MyXterm 0.1.0 — безкоштовний SSH-клієнт з відкритим кодом і SFTP-оглядачем для Windows 10 і 11 на ПК з x64. Цей допис коротко розповідає, що працює, як це встановити й що ми ще не тестували. Усе докладно, від вкладок WSL до COM-портів, — у новому посібнику [MyXterm у Windows](/articles/myxterm-on-windows).

## Встановлення

- **Інсталятор:** `.msi` встановлюється для всіх користувачів у `C:\Program Files\MyXterm` і оновлюється на місці. Для тихого встановлення: `msiexec /i <file>.msi /qn`.
- **Переносна версія:** `.zip` не потребує ні інсталятора, ні прав адміністратора. Сесії, налаштування й довірені хости лежать у теці `data` поруч із `myxterm.exe`, тож програма працює і з флешки.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, потім `scoop install myxterm/myxterm`.
- **Microsoft Store:** надіслано 4 грудня, досі проходить сертифікацію.

Файли для Windows поки не підписані цифровим підписом коду, тож SmartScreen показує «Windows захистив ваш ПК» (Windows protected your PC). Звірте файл із `SHA256SUMS`, потім виберіть **«Докладніше»** (More info) і **«Усе одно запустити»** (Run anyway). Усі файли — на [сторінці завантаження](/download-windows).

## Що працює

- **Локальні вкладки:** за замовчуванням PowerShell 7 або Windows PowerShell; cmd, Git Bash, MSYS2, Cygwin і кожен дистрибутив WSL — у списку оболонок.
- **SSH:** за замовчуванням вбудований рушій, бо клієнт OpenSSH у Windows не вміє ділити одне з’єднання між панелями; системний OpenSSH можна вибрати для кожної сесії. Ключі хостів перевіряються під час першого підключення й зберігаються в тому самому файлі `known_hosts`, що й в OpenSSH.
- **Files і Commander:** SFTP поруч із терміналом на тому самому з’єднанні та копіювання у двох панелях між ПК і сервером.
- **Віддалений робочий стіл** у вкладці (поки експериментальній) або в Підключенні до віддаленого робочого стола, якщо вам так зручніше. VNC відкривається у вашому переглядачі VNC; вбудована вкладка VNC є на [дорожній карті](/roadmap). Serial-консолі на COM-портах.
- **Паролі** в Диспетчері облікових даних Windows, ніколи не у файлі.
- **Сполучення клавіш** з Ctrl+Shift, як у Windows Terminal. Символи AltGr, як-от @ і {, працюють у терміналах.

Реліз-кандидат 5 протестовано вручну у Windows 11 Enterprise 24H2: інсталятор, вкладки PowerShell і cmd, розділення, SSH за ключем, SFTP, перенаправлення порту й SOCKS-проксі. Ці знімки екрана зроблено у Windows 11 6 грудня, із SSH до того самого ПК:

![Дві панелі PowerShell в одній вкладці, кожна з позначкою LOCAL](/assets/os/windows-terminal-split-dark.png)
![Картка нового ключа хоста з відбитком SHA256 і кнопками Trust and save, Trust once та Cancel](/assets/os/windows-hostkey-dark.png)
![Термінал SSH із панеллю Files (SFTP) поруч](/assets/os/windows-files-dark.png)
![Commander: цей ПК і сервер поруч, копіювання з перевіркою](/assets/os/windows-commander-dark.png)
![Закриття вкладки PROD спершу питає підтвердження](/assets/os/windows-prod-strip-dark.png)

## Відомі обмеження

- Підпису коду ще немає, і немає збірки для ARM64.
- Вручну у Windows ще не тестовано: сесію віддаленого робочого стола з Windows на інший комп’ютер, serial зі справжнім адаптером, X11-перенаправлення, масштабування екрана 125 % і 150 %, а також оновлення зсередини застосунку.
- Сполучення із Shift і клавішею розділового знака відповідають американській розкладці: на німецькій розкладці Ctrl+Shift+, не відкриває Settings.

## Розкажіть нам

Знайшли проблему або щось працює на вашому ПК інакше? Створіть [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) або відкрийте [завдання (issue)](https://github.com/adramelech/MyXterm/issues). Більшість виправлень виходить за години чи дні.
