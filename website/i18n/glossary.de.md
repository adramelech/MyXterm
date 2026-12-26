# German glossary for myxterm.org/de/

For translators and reviewers of website/i18n/de.toml. The reader is a network engineer, sysadmin or SRE who knows
the English terms and uses many of them in German. Write for them, not word for word: a German technical writer's
sentence, formal „Sie“, facts exactly as in the English source.

## Never translated

- Product and company names: MyXterm, MobaXterm, Mobatek, PuTTY, SecureCRT, VanDyke, Termius, Royal TS / TSX,
  Remote Desktop Manager, Devolutions, Tabby, Xshell, NetSarang, OpenSSH, GitHub (GitHub Releases, GitHub Actions,
  GitHub Discussions), Homebrew, MacPorts, Remmina, FreeRDP, TigerVNC, RealVNC, TightVNC, UltraVNC, 1Password,
  Bitwarden, KeePassXC, GNOME Keyring, KWallet, Secret Service, Wine, PlayOnMac, CrossOver, Zed, GPUI, Rust,
  JetBrains Mono, Windows App (Microsoft's RDP client).
- Protocols and standards: SSH, SFTP, FTP/FTPS, Telnet, RDP, VNC, mosh, SOCKS, X11, Wayland, Vulkan, Direct3D, D-Bus,
  OSC 7, MFA, keyboard-interactive, ProxyJump, ed25519, SHA-256, DCO, CI, GPU, CLI.
- Environment tags as the app shows them: PROD, STG, LAB (in running text "Staging" and "Lab" are fine).
- Everything in `<code>`, `<kbd>`, `<pre>`: commands, paths, file names, keys, package names, feature IDs (APP-102).
  Keys stay as printed on the site (Ctrl, Shift, Alt, Insert), not Strg/Umschalt/Einfg, because the app shows them so.
- Licence names: Apache-2.0, Apache License 2.0, MIT.
- **The app's own UI labels**, because the app interface is in English: Hosts page, Sessions sidebar, Files dock,
  Commander, "Connect to PROD", menu commands (File → Import MobaXterm Sessions), "Run on N hosts". Name the place
  in German around them: „die Seite Hosts“, „das Files-Dock“, „die Seitenleiste Sessions“.
- Third-party UI labels: give the German label the reader sees on a German system, then the English one in
  parentheses at the first step: „Weitere Informationen“ (More info), „Trotzdem ausführen“ (Run anyway),
  „Dennoch öffnen“ (Open Anyway), „Systemeinstellungen“ → „Datenschutz & Sicherheit“, „Immer erlauben“,
  „Alle extrahieren“, Windows-Anmeldeinformationsverwaltung, Schlüsselbundverwaltung, Schlüsselbund „Anmeldung“,
  Remotedesktopverbindung, Bildschirmfreigabe, Ordner „Programme“, „Desktopentwicklung mit C++“.
- Plates on the site: PREVIEW and RC1 stay (PREVIEW matches the preview-… release tags; RC1 is the release-candidate plate since 2026-12-03, replacing PRE-ALPHA).

## Established German technical terms

| English | German |
|---|---|
| SSH client | SSH-Client (der) |
| SFTP client | SFTP-Client |
| connection manager | Verbindungsmanager (SSH connection manager: SSH-Verbindungsmanager) |
| SSH manager | SSH-Manager |
| MobaXterm alternative | MobaXterm-Alternative (title, heading), Alternative zu MobaXterm (running text) |
| free, open-source | kostenlos, Open Source (compound: kostenloser Open-Source-SSH-Client) |
| release candidate | Release Candidate (RC); „ist ein Release Candidate“, „beim ersten Release Candidate“ |
| stable release | stabiles Release |
| code-signed / signed and notarized | codesigniert / signiert und von Apple notarisiert |
| pre-alpha (only in news posts written before 2026-12-03; never for the current status) | Pre-Alpha |
| unsigned preview build | unsignierter Vorschau-Build |
| signed release | signiertes Release |
| build from source | aus dem Quellcode bauen; Build aus dem Quellcode |
| saved hosts / sessions | gespeicherte Hosts / Sessions (desktop session on Linux: Sitzung) |
| tab / tabbed terminals | Tab / Terminals in Tabs |
| pane / split panes | Bereich / geteilte Bereiche |
| jump host | Jump-Host |
| hop chain | Hop-Kette |
| host key / fingerprint | Host-Key / Fingerprint |
| a changed host key is a hard stop | ein geänderter Host-Key führt zum harten Abbruch |
| tunnel | Tunnel (SSH-Tunnel) |
| serial console / port | serielle Konsole / serieller Port |
| keychain (generic) | Schlüsselbund des Betriebssystems |
| macOS Keychain / login keychain | macOS-Schlüsselbund / Schlüsselbund „Anmeldung“ |
| Windows Credential Manager | Windows-Anmeldeinformationsverwaltung |
| credentials | Zugangsdaten |
| secrets | Geheimnisse |
| identity strip | Identitätsstreifen |
| environment tag | Umgebungsmarkierung |
| production (hosts) | Produktion, Produktiv-Hosts |
| paste guard | Einfügeschutz |
| scrollback | Scrollback |
| command palette | Befehlspalette |
| verified transfers | verifizierte Übertragungen |
| telemetry | Telemetrie |
| paid edition | kostenpflichtige Edition |
| licence key | Lizenzschlüssel |
| issue (GitHub) | Issue (das) |
| release notes | Release Notes |
| changelog (vendor's) | Changelog |
| demo mode / synthetic demo data | Demo-Modus / fiktive Demodaten |
| partial / planned (status) | teilweise / geplant |

## Phrases to avoid

On the comparison pages and everywhere else (the English rules in website/README.md apply in every language):

- „kostenloses MobaXterm“, „kostenlose Version von MobaXterm“ (MyXterm is not a version of MobaXterm),
  „MobaXterm-Klon“, „MobaXterm 2“, „MobaXterm für Mac/Linux“ as a description of MyXterm. Allowed:
  „MobaXterm-Alternative für Mac“, „Alternative zu MobaXterm für macOS“, and the question „Gibt es MobaXterm für den
  Mac?“ answered with the sourced fact.
- „beste“, „schnellste“, „Nr. 1“, „professionell“ as a claim, any claim the English page does not make. Note that
  „am besten“ is caught too; rephrase.
- Anything about how the text was produced.
- Denglisch where German is normal: „downloaden“ (write „herunterladen“), „klicken auf den Button“ (write
  „klicken Sie auf …“ / „Schaltfläche“), „Features“ in running text (write „Funktionen“; feature IDs stay).

The `banned` list in website/i18n/de.toml enforces the first two groups; `keep` lists the names that must survive.

## Typography

- Quotes „…“ (inner ‚…‘); `<q>` elements get German quotes from `lang="de"` automatically.
- Numbers: 10.000, 9,9 MB, dates 28.11.2026 (long form 28. November 2026); prices as the vendor publishes them
  ($10, €65).
- Formal „Sie“ throughout, capitalised (Sie, Ihr, Ihnen).
