# Spanish glossary for myxterm.org/es/

For translators and reviewers of website/i18n/es.toml. The reader is a network engineer, sysadmin or SRE in Spain or
Latin America who knows the English terms. Write for them, not word for word: neutral international Spanish, a
technical writer's sentence, facts exactly as in the English source.

## Register

- Avoid «usted» and «tú» where an impersonal form reads naturally: «se puede compilar», «conviene comprobar»,
  infinitives in step lists («Descargar el .zip y comprobar su SHA-256»), «hay que…». Questions in a FAQ may use the
  first person, as a reader would ask them («¿Dónde se guardan mis contraseñas?»).
- Quoted UI labels of Windows or macOS keep the wording of the Spanish system, even when it uses «su»
  («Windows protegió su PC»).
- No regionalisms: write «equipo» for a computer («ordenador», Spain, and «computadora», Latin America, are both
  avoided), «archivo», not «fichero», and «hacer clic», not «pinchar» or «cliquear».

## Never translated

- Product and company names: MyXterm, MobaXterm, Mobatek, PuTTY, SecureCRT, VanDyke, Termius, Royal TS / TSX,
  Remote Desktop Manager, Devolutions, Tabby, Xshell, NetSarang, OpenSSH, GitHub (GitHub Releases, GitHub Actions,
  GitHub Discussions), Homebrew, MacPorts, Remmina, FreeRDP, TigerVNC, RealVNC, TightVNC, UltraVNC, 1Password,
  Bitwarden, KeePassXC, GNOME Keyring, KWallet, Secret Service, Wine, PlayOnMac, CrossOver, Zed, GPUI, Rust,
  JetBrains Mono, Windows App, Launchpad, Finder, Terminal (the macOS app).
- Protocols and standards: SSH, SFTP, FTP/FTPS, Telnet, RDP, VNC, mosh, SOCKS, X11, Wayland, Vulkan, Direct3D, D-Bus,
  OSC 7, MFA, keyboard-interactive, ProxyJump, ed25519, SHA-256, DCO, CI, GPU, CLI, loopback.
- Environment tags as the app shows them: PROD, STG, LAB (in running text «staging» and «lab» stay as in English).
- Everything in `<code>`, `<kbd>`, `<pre>`: commands, paths, file names, keys, package names, feature IDs (APP-102).
- Licence names: Apache-2.0, Apache License 2.0, MIT. Vendor edition names: Home, Professional, Starter, Pro, Team,
  Business, Enterprise, Single User, Solo.
- **The app's own UI labels**, because the app interface is in English: Hosts page, Sessions sidebar, Files dock,
  Commander, command palette items, menu commands (File → Import MobaXterm Sessions), "Connect to PROD", Run on N hosts.
  Name the place in Spanish around them: «la página Hosts», «el panel Files», «la barra lateral Sessions».
- Third-party UI labels: give the label the reader sees on a Spanish system, then the English one in parentheses
  where it helps: «Más información» (More info), «Ejecutar de todas formas» (Run anyway), «Abrir igualmente»
  (Open Anyway), «Permitir siempre» (Always Allow), «Ajustes del Sistema» → «Privacidad y seguridad», «Administrador de
  credenciales», «Acceso a Llaveros», «Conexión a Escritorio remoto», «Compartir Pantalla», «Contraseñas y claves».
- Plates on the site: PREVIEW stays (it matches the preview-… release tags); RC1 stays RC1 (the release-candidate plate since 2026-12-03, replacing PRE-ALPHA/«PREALFA»).

## Fixed translations

| English | Spanish |
|---|---|
| SSH client | cliente SSH |
| SFTP client | cliente SFTP |
| connection manager | gestor de conexiones (SSH connection manager: gestor de conexiones SSH) |
| SSH manager | gestor SSH |
| MobaXterm alternative | alternativa a MobaXterm |
| free, open-source | gratuito y de código abierto |
| release candidate | versión candidata (release candidate, RC); «está en versión candidata» |
| stable release | versión estable |
| code-signed / signed and notarized | firmado con firma de código / firmado y notarizado por Apple |
| pre-alpha (only in news posts written before 2026-12-03; never for the current status) | prealfa |
| unsigned preview build | versión preliminar sin firmar (a build in general: compilación) |
| signed release | versión firmada |
| release (GitHub) | versión; GitHub Releases stays as a name |
| build from source | compilar desde el código fuente |
| saved hosts / sessions | hosts guardados / sesiones guardadas |
| tab / tabbed terminals | pestaña / terminales en pestañas |
| pane / split panes | panel / paneles divididos |
| jump host | host de salto |
| hop chain | cadena de saltos |
| host key / fingerprint | clave de host / huella digital |
| a changed host key is a hard stop | una clave de host cambiada detiene la conexión sin excepciones |
| tunnel | túnel (túnel SSH) |
| serial console / serial port | consola serie / puerto serie |
| keychain (generic, OS keychain) | llavero del sistema operativo |
| macOS Keychain / login keychain | Llavero de macOS / llavero de inicio de sesión |
| Windows Credential Manager | Administrador de credenciales de Windows |
| identity strip | franja de identidad |
| environment tag | etiqueta de entorno |
| production (hosts) | producción, hosts de producción |
| paste guard | protección de pegado |
| scrollback | historial de desplazamiento |
| command palette | paleta de comandos |
| verified transfers | transferencias verificadas |
| snippets | fragmentos de comandos |
| telemetry | telemetría |
| paid edition | edición de pago |
| licence key | clave de licencia |
| issue (GitHub) | incidencia (issue) |
| release notes | notas de la versión |
| changelog (vendor's) | registro de cambios |
| demo mode / synthetic demo data | modo demo / datos de demostración ficticios |
| partial / planned (status) | parcial / previsto |
| workflow artifact | artefacto del workflow |

## Phrases to avoid

On the comparison pages and everywhere else (the English rules in website/README.md apply in every language):

- «MobaXterm gratis», «versión gratuita de MobaXterm» (MyXterm is not a version of MobaXterm), «clon de MobaXterm»,
  «MobaXterm 2», «MobaXterm para Mac/Linux» as a description of MyXterm. Allowed: «alternativa a MobaXterm para Mac»,
  and the question «¿Existe MobaXterm para Mac?» answered with the sourced fact.
- «el mejor cliente», «la mejor alternativa», «el más rápido», «número 1», «de nivel profesional», any claim the
  English page does not make. Spanish listicles use these freely; the site does not.
- Anything about how the text was produced.
- Anglicisms where Spanish has a settled word: «loguearse» (write «iniciar sesión»), «customizar» («personalizar»),
  «setear» («configurar»), «feature» («función»). Settled loanwords stay: shell, prompt, commit, push, pull request,
  plugin, script, hash.

The `banned` list in website/i18n/es.toml enforces the first two groups; `keep` lists the names that must survive.

## Typography

- Opening «¿» and «¡»; quotes «comillas angulares», inner “inglesas”.
- Numbers: 10&nbsp;000 (no-break space), decimal comma (9,9 MB); dates 28/11/2026 or «28 de noviembre de 2026»;
  prices as the vendor publishes them ($10, €65).
- Lowercase for languages, months and weekdays (español, noviembre, lunes).
