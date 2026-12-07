---
title: "MobaXterm для Linux? MyXterm 0.1.0"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm працює лише у Windows. MyXterm 0.1.0 — безкоштовний SSH-клієнт із SFTP для Linux: .deb, .rpm або AppImage, Wayland і X11, serial.
image: assets/os/linux-hosts-dark.png
image_alt: Сторінка Hosts у Linux зі збереженими сесіями з мітками PROD, STG і LAB, темна тема.
image_caption: Linux, 6 грудня 2026 року. Демонстраційні хости на адресах для документації.
source: 408f6d5d92db
---

MobaXterm — програма для Windows, у Linux вона не працює. MyXterm — безкоштовний аналог з відкритим кодом: SSH-клієнт із SFTP-оглядачем, а 0.1.0 працює на x64-стільницях Linux під Wayland або X11 із драйвером Vulkan. Ось що працює, як це встановити й що ще не протестовано. Подробиці, від правил вікон до групи `dialout`, — у новому посібнику [MyXterm у Linux](/articles/myxterm-on-linux).

## Встановлення

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. Залиште `./`, щоб apt використав локальний файл.
- **Fedora, RHEL і сумісні, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm` або `sudo zypper install` з тим самим файлом.
- **Усюди інде:** AppImage (потрібен FUSE або `--appimage-extract-and-run`) чи переносний `.tar.gz`, що тримає свої дані в теці поруч із програмою.

Пакети поки не підписані GPG; перевіряйте їх командою `sha256sum -c SHA256SUMS --ignore-missing`. Усі файли — на [сторінці завантаження](/download-linux).

Щоночі CI встановлює, запускає, оновлює й видаляє пакети у свіжих контейнерах: `.deb` на Ubuntu 22.04, 24.04 і 26.04 та Debian 12, `.rpm` на Rocky Linux 9, AlmaLinux 9 і Fedora, а AppImage на Ubuntu 24.04. Вручну MyXterm запускали на стільниці GNOME в Ubuntu 26.04 під Wayland і X11.

## Що працює

- **SSH** за замовчуванням через системний OpenSSH, тож `~/.ssh/config`, ваш агент і ключі працюють так само, як у терміналі. Хости з `~/.ssh/config` показано в бічній панелі. Вбудований рушій можна вибрати для кожної сесії окремо.
- **Files і Commander:** SFTP на тому самому з’єднанні та копіювання у двох панелях між вашим комп’ютером і сервером.
- **Паролі** в Secret Service: GNOME Keyring, KWallet або KeePassXC. Без нього MyXterm повідомляє про це й ніколи не переходить на файл.
- **Serial-консолі:** один раз додайте себе до групи `dialout` (`uucp` в Arch) і увійдіть у систему знову.
- **Віддалений робочий стіл** у вкладці (поки експериментальній), із xrdp і серверами Windows; Remmina або FreeRDP, якщо вам так зручніше. VNC відкривається в vncviewer або Remmina; вбудована вкладка VNC є на [дорожній карті](/roadmap).
- **Сполучення клавіш** з Ctrl+Shift, як у GNOME Terminal.

Ці знімки екрана зроблено на стільниці Linux 6 грудня, із SSH до того самого комп’ютера:

![Вкладка, розділена на дві панелі термінала](/assets/os/linux-terminal-split-dark.png)
![Картка нового ключа хоста з відбитком SHA256](/assets/os/linux-hostkey-dark.png)
![Термінал SSH із панеллю Files (SFTP) поруч](/assets/os/linux-files-dark.png)
![Commander: цей комп’ютер і сервер поруч, копіювання з перевіркою](/assets/os/linux-commander-dark.png)
![Сесія SSH з міткою PROD на смузі ідентифікації, у вкладці та в рядку стану](/assets/os/linux-prod-strip-dark.png)

## Відомі обмеження

- Лише x64, поки що без підписів GPG і без репозиторію apt чи dnf.
- Wayland перевірено менше, ніж X11, а стільниці, відмінні від GNOME, вручну не перевірено.
- Вкладка віддаленого робочого стола поки не може підключитися до GNOME Remote Desktop; X11-перенаправлення працює частково.
- Serial зі справжнім адаптером і методи введення, як-от IBus і fcitx5, у Linux не тестовано.

## Розкажіть нам

Користуєтеся іншим дистрибутивом чи стільницею? Розкажіть, як усе минуло. Створіть [GitHub Discussion](https://github.com/adramelech/MyXterm/discussions) або відкрийте [завдання (issue)](https://github.com/adramelech/MyXterm/issues); більшість виправлень виходить за години чи дні.
