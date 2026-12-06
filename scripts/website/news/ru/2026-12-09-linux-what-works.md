---
title: "MobaXterm для Linux? MyXterm 0.1.0 в Linux"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm есть только для Windows. MyXterm 0.1.0 — бесплатный SSH-клиент с SFTP для Linux: .deb, .rpm, AppImage, Wayland и X11, хранилище ключей, serial.
image: assets/os/linux-hosts-dark.png
image_alt: Страница Hosts в Linux с сохранёнными сессиями с метками PROD, STG и LAB, тёмная тема.
image_caption: Linux, 6 декабря 2026 года. Демонстрационные хосты с адресами для документации.
source: 408f6d5d92db
---

MobaXterm — программа для Windows, в Linux она не работает. MyXterm — бесплатный аналог с открытым кодом: SSH-клиент с SFTP-браузером, и 0.1.0 работает на x64-компьютерах с Linux под Wayland или X11 с драйвером Vulkan. Здесь — что работает, как установить и что ещё не проверено. Подробности, от правил окон до группы `dialout`, — в новом руководстве [MyXterm в Linux](/articles/myxterm-on-linux).

## Установка

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. Не убирайте `./`, чтобы apt взял локальный файл.
- **Fedora, RHEL и совместимые, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm` или `sudo zypper install` с тем же файлом.
- **Любой другой дистрибутив:** AppImage (ему нужен FUSE или `--appimage-extract-and-run`) либо переносимый `.tar.gz`, который хранит данные в папке рядом с программой.

Пакеты пока не подписаны GPG; проверьте их командой `sha256sum -c SHA256SUMS --ignore-missing`. Все файлы лежат на [странице загрузки](/download-linux).

Каждую ночь CI устанавливает, запускает, обновляет и удаляет пакеты в чистых контейнерах: `.deb` в Ubuntu 22.04, 24.04 и 26.04 и Debian 12, `.rpm` в Rocky Linux 9, AlmaLinux 9 и Fedora, AppImage в Ubuntu 24.04. Вручную MyXterm запускали на рабочем столе GNOME в Ubuntu 26.04 под Wayland и X11.

## Что работает

- **SSH** по умолчанию через ваш системный OpenSSH, поэтому `~/.ssh/config`, агент и ключи работают так же, как в терминале. Хосты из `~/.ssh/config` показаны в боковой панели. Для отдельной сессии можно выбрать встроенный движок.
- **Files и Commander:** SFTP через то же соединение и копирование в двух панелях между вашим компьютером и сервером.
- **Пароли** в Secret Service: GNOME Keyring, KWallet или KeePassXC. Без него MyXterm сообщает об этом и не использует файл как запасной вариант.
- **Serial-консоли:** один раз добавьте себя в группу `dialout` (в Arch — `uucp`) и войдите в систему заново.
- **Удалённый рабочий стол** во вкладке (пока экспериментальной), с xrdp и серверами Windows; Remmina или FreeRDP, если вы предпочитаете их. VNC открывается в vncviewer или Remmina; встроенная вкладка VNC есть в [дорожной карте](/roadmap).
- **Сочетания клавиш** с Ctrl+Shift, как в GNOME Terminal.

Эти скриншоты сняты на рабочем столе Linux 6 декабря, SSH шёл на тот же компьютер:

![Вкладка, разделённая на две панели терминала](/assets/os/linux-terminal-split-dark.png)
![Карточка нового ключа хоста с отпечатком SHA256](/assets/os/linux-hostkey-dark.png)
![Терминал SSH с панелью Files (SFTP) рядом](/assets/os/linux-files-dark.png)
![Commander: этот компьютер и сервер рядом, копирование с проверкой](/assets/os/linux-commander-dark.png)
![Сессия SSH с меткой PROD на полосе идентификации, во вкладке и в строке состояния](/assets/os/linux-prod-strip-dark.png)

## Известные ограничения

- Только x64, GPG-подписей и репозитория apt или dnf пока нет.
- Wayland проверен меньше, чем X11, а рабочие столы, кроме GNOME, вручную не проверены.
- Вкладка удалённого рабочего стола пока не подключается к GNOME Remote Desktop; X11-перенаправление поддерживается частично.
- Serial с настоящим адаптером и методы ввода вроде IBus и fcitx5 в Linux не проверялись.

## Расскажите нам

Используете другой дистрибутив или рабочий стол? Расскажите, как всё прошло. Начните [обсуждение на GitHub](https://github.com/adramelech/MyXterm/discussions) или откройте [задачу (issue)](https://github.com/adramelech/MyXterm/issues); большинство исправлений выходит в течение нескольких часов или дней.
