# Ukrainian glossary for myxterm.org/uk/

For translators and reviewers of website/i18n/uk.toml. The reader is a network engineer, sysadmin or SRE who knows
the English terms. Write for them, not word for word: a Ukrainian technical writer's sentence, formal «ви»
(lowercase), facts exactly as in the English source. Translate from the English source, not from another language's
catalog.

## Never translated

- Product and company names: MyXterm, MobaXterm, Mobatek, PuTTY, SecureCRT, VanDyke, Termius, Royal TS / TSX,
  Remote Desktop Manager, Devolutions, Tabby, Xshell, NetSarang, OpenSSH, GitHub (GitHub Releases, GitHub Actions,
  GitHub Discussions), Homebrew, MacPorts, Remmina, FreeRDP, TigerVNC, RealVNC, TightVNC, UltraVNC, 1Password,
  Bitwarden, KeePassXC, GNOME Keyring, KWallet, Secret Service, Wine, PlayOnMac, CrossOver, Zed, GPUI, Rust,
  JetBrains Mono, Windows App (Microsoft's RDP client).
- Protocols and standards: SSH, SFTP, FTP/FTPS, Telnet, RDP, VNC, mosh, SOCKS, X11, Wayland, Vulkan, Direct3D, D-Bus,
  OSC 7, MFA, keyboard-interactive, ProxyJump, ed25519, SHA-256, DCO, CI, GPU, CLI.
- Environment tags as the app shows them: PROD, STG, LAB (in running text «staging» and «лабораторія» are fine).
- Everything in `<code>`, `<kbd>`, `<pre>`: commands, paths, file names, keys, package names, feature IDs (APP-102).
  Keys stay as printed on the site (Ctrl, Shift, Alt), because the app shows them so.
- Licence names: Apache-2.0, Apache License 2.0, MIT.
- **The app's own UI labels**, because the app interface is in English: Hosts page, Sessions sidebar, Files dock,
  Commander, "Connect to PROD", menu commands (File → Import MobaXterm Sessions), "Run on N hosts". Name the place
  in Ukrainian around them: «сторінка Hosts», «панель Files», «бічна панель Sessions».
- Third-party UI labels: give the label the reader sees on a Ukrainian system, then the English one in parentheses
  at the first step, so a reader with an English system can follow too: «Докладніше» (More info), «Усе одно
  запустити» (Run anyway), «Усе одно відкрити» (Open Anyway), «Системні параметри» → «Приватність і безпека»
  (System Settings → Privacy &amp; Security), «Диспетчер облікових даних» (Credential Manager), «В’язка ключів»
  (Keychain), в’язка «Вхід» (login). These labels have not been checked on a Ukrainian system: a reviewer should
  confirm them.
- Plates on the site: PREVIEW and RC1 stay (PREVIEW matches the preview-… release tags; RC1 is the release-candidate plate since 2026-12-03, replacing PRE-ALPHA).

## Fixed translations

| English | Ukrainian |
|---|---|
| SSH client | SSH-клієнт |
| SFTP client | SFTP-клієнт |
| connection manager | менеджер підключень (SSH connection manager: менеджер SSH-підключень) |
| SSH manager | SSH-менеджер |
| MobaXterm alternative | аналог MobaXterm (title, heading), альтернатива MobaXterm (running text) |
| free, open-source | безкоштовний, з відкритим кодом (full: з відкритим вихідним кодом) |
| release candidate | реліз-кандидат (RC); «це реліз-кандидат», «перший реліз-кандидат» |
| stable release | стабільний реліз |
| code-signed / signed and notarized | підписаний (підпис коду) / підписаний і нотаризований Apple |
| pre-alpha (only in news posts written before 2026-12-03; never for the current status) | пре-альфа |
| unsigned preview build | непідписана попередня збірка |
| signed release | підписаний реліз |
| build from source | зібрати з вихідного коду; збирання з вихідного коду |
| download (verb, button) | завантажити; download page: сторінка завантаження |
| account | обліковий запис |
| saved hosts / sessions | збережені хости / сесії (desktop session on Linux: сеанс) |
| tab / tabbed terminals | вкладка / термінали у вкладках |
| pane / split panes | панель / розділення на панелі |
| jump host | jump-хост |
| hop chain | ланцюжок переходів |
| host key / fingerprint | ключ хоста / відбиток |
| a changed host key is a hard stop | змінений ключ хоста — жорстка зупинка |
| tunnel | тунель (SSH-тунель) |
| serial console / port | serial-консоль / послідовний порт |
| keychain (generic) | сховище ключів ОС |
| macOS Keychain / login keychain | В’язка ключів macOS / в’язка «Вхід» |
| Windows Credential Manager | Диспетчер облікових даних Windows |
| credentials | облікові дані |
| secrets | секрети |
| identity strip | смуга ідентифікації |
| environment tag | мітка середовища |
| production (hosts) | продакшн, продакшн-хости (PROD) |
| paste guard | захист вставлення |
| scrollback | буфер прокручування |
| command palette | палітра команд |
| verified transfers | передавання з перевіркою |
| telemetry | телеметрія |
| paid edition | платна редакція |
| licence key | ліцензійний ключ |
| issue (GitHub) | завдання (issue) |
| release notes | примітки до релізу |
| changelog (vendor's) | список змін |
| demo mode / synthetic demo data | демо-режим / вигадані демонстраційні дані |
| partial / planned (status) | частково / заплановано |
| screenshot | знімок екрана |

## Phrases to avoid

On the comparison pages and everywhere else (the English rules in website/README.md apply in every language):

- «безкоштовний MobaXterm», «безкоштовна версія MobaXterm» (MyXterm is not a version of MobaXterm),
  «клон MobaXterm», «MobaXterm 2», «MobaXterm для Mac/Linux» as a description of MyXterm. Allowed: «аналог MobaXterm
  для Mac», «альтернатива MobaXterm для macOS», and the question «Чи є MobaXterm для Mac?» answered with the sourced
  fact.
- «найкращий», «найшвидший», «№ 1», «професійний рівень», any claim the English page does not make. «Найкраще»
  is caught too; rephrase.
- Anything about how the text was produced.
- Russianisms and calques: «являється» (write «є»), «на протязі» («протягом»), «слідуючий» («наступний»),
  «співпадати» («збігатися»), «приймати участь» («брати участь»), «кликнути» («натиснути»), «фіча» («функція»).

The `banned` list in website/i18n/uk.toml enforces the first two groups; `keep` lists the names that must survive.

## Typography

- Quotes «…», inner „…“; a dash is « — » with a no-break space before it (`&nbsp;—`).
- Apostrophe: ’ (U+2019) in words such as «з’єднання», «в’язка», «пам’ять».
- Numbers: 10&nbsp;000, 9,9 МБ, 1,5 ГБ; dates 28.11.2026 or 28 листопада 2026 р.; prices as the vendor publishes
  them ($10, €65).
- Formal «ви» throughout, lowercase (ви, ваш, вам).
