# Russian glossary for myxterm.org/ru/

For translators and reviewers of website/i18n/ru.toml. The reader is a network engineer, sysadmin or SRE who knows
the English terms. Write for them, not word for word: a Russian technical writer's sentence, formal «вы» (lowercase),
facts exactly as in the English source.

## Never translated

- Product and company names: MyXterm, MobaXterm, Mobatek, PuTTY, SecureCRT, VanDyke, Termius, Royal TS / TSX,
  Remote Desktop Manager, Devolutions, Tabby, OpenSSH, GitHub (GitHub Releases, GitHub Actions, GitHub Discussions),
  Homebrew, MacPorts, Remmina, FreeRDP, TigerVNC, RealVNC, TightVNC, UltraVNC, 1Password, Bitwarden, KeePassXC,
  GNOME Keyring, KWallet, Secret Service, Wine, PlayOnMac, CrossOver, Zed, GPUI, Rust, JetBrains Mono.
- Protocols and standards: SSH, SFTP, FTP/FTPS, Telnet, RDP, VNC, mosh, SOCKS, X11, Wayland, Vulkan, Direct3D, D-Bus,
  OSC 7, MFA, keyboard-interactive, ProxyJump, ed25519, SHA-256, DCO, CI, GPU, CLI.
- Environment tags as the app shows them: PROD, STG, LAB (in running text «staging», «lab» may stay as in English).
- Everything in `<code>`, `<kbd>`, `<pre>`: commands, paths, file names, keys, package names, feature IDs (APP-102).
- Licence names: Apache-2.0, Apache License 2.0, MIT.
- **The app's own UI labels**, because the app is in English: Hosts page, Sessions sidebar, Files dock, Commander,
  command palette items, menu commands (File → Import MobaXterm Sessions), "Connect to PROD". Name the place in Russian
  around them: «страница Hosts», «панель Files», «команда File → Import MobaXterm Sessions».
- Third-party UI labels: give the Russian label the reader sees on a Russian system, then the English one in
  parentheses, e.g. «Подробнее» (More info), «Выполнить в любом случае» (Run anyway), «Всё равно открыть» (Open Anyway),
  «Системные настройки» → «Конфиденциальность и безопасность», «Диспетчер учётных данных», «Связка ключей».
- Plates on the site: PREVIEW stays (it matches the preview-… release tags); RC1 stays RC1 (the release-candidate plate since 2026-12-03, replacing PRE-ALPHA/«ПРЕ-АЛЬФА»).

## Fixed translations

| English | Russian |
|---|---|
| SSH client | SSH-клиент |
| SFTP client | SFTP-клиент |
| connection manager | менеджер подключений (SSH connection manager: менеджер SSH-подключений) |
| SSH manager | SSH-менеджер |
| MobaXterm alternative | аналог MobaXterm (in a title or heading), альтернатива MobaXterm (in running text) |
| free, open-source | бесплатный, с открытым исходным кодом (short: с открытым кодом) |
| release candidate | релиз-кандидат (RC); «это релиз-кандидат», «первый релиз-кандидат» |
| stable release | стабильный релиз |
| code-signed / signed and notarized | подписан (подпись кода) / подписан и нотаризован Apple |
| pre-alpha (only in news posts written before 2026-12-03; never for the current status) | пре-альфа |
| unsigned preview build | неподписанная предварительная сборка |
| signed release | подписанный релиз |
| build from source | собрать из исходного кода; сборка из исходного кода |
| saved hosts / sessions | сохранённые хосты / сессии |
| session | сессия (desktop session on Linux: сеанс) |
| tab / tabbed terminals | вкладка / терминалы во вкладках |
| pane / split panes | панель / разделение на панели |
| jump host | jump-хост |
| hop chain | цепочка переходов |
| host key / fingerprint | ключ хоста / отпечаток |
| a changed host key is a hard stop | изменившийся ключ хоста — жёсткая остановка |
| tunnel | туннель (SSH-туннель) |
| serial console | serial-консоль; serial port: последовательный порт |
| keychain (generic) | хранилище ключей ОС |
| macOS Keychain / login keychain | Связка ключей macOS / связка ключей «Вход» |
| Windows Credential Manager | Диспетчер учётных данных Windows |
| identity strip | полоса идентификации |
| environment tag | метка окружения |
| production (hosts) | боевые хосты; продакшен (PROD) |
| paste guard | защита вставки |
| scrollback | буфер прокрутки |
| command palette | палитра команд |
| verified transfers | проверяемые передачи |
| telemetry | телеметрия |
| paid edition | платная редакция |
| licence key | лицензионный ключ |
| issue (GitHub) | задача (issue) |
| release notes | примечания к релизу |
| changelog (vendor's) | список изменений |
| demo mode / synthetic demo data | демо-режим / демонстрационные (вымышленные) данные |
| partial / planned (status) | частично / в планах |
| in progress (status) | в работе |
| development log / commit | журнал разработки / коммит |
| post (news) / Atom feed | публикация / Atom-лента |
| changelog (ours) / roadmap | список изменений / дорожная карта |
| docs | документация |

## Phrases to avoid

On the comparison pages and everywhere else (the English rules in website/README.md apply in every language):

- «бесплатный MobaXterm», «бесплатная версия MobaXterm» (MyXterm is not a version of MobaXterm), «клон MobaXterm»,
  «MobaXterm 2», «MobaXterm для Mac/Linux» as a description of MyXterm. Allowed: «аналог MobaXterm для Mac», and the
  question «Есть ли MobaXterm для Mac?» answered with the sourced fact.
- «лучший», «самый быстрый», «№ 1», «профессиональный уровень», any claim the English page does not make.
- Anything about how the text was produced.
- English calques: «кликнуть на кнопку» (write «нажать»), «имплементация», «юзер», «фича» (write «функция»).

The `banned` list in website/i18n/ru.toml enforces the first group; `keep` lists the names that must survive.

## Typography

- Quotes «ёлочки», inner „лапки“; a dash is « — » with a no-break space before it (`&nbsp;—`).
- Numbers: 10&nbsp;000, 1,5 МБ, dates 28.11.2026 or 28&nbsp;ноября 2026&nbsp;г.; prices as published ($10, €65).
- «ё» where it is pronounced (сохранённые, учётные).
