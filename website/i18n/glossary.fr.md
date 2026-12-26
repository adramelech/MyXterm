# French glossary for myxterm.org/fr/

For translators and reviewers of website/i18n/fr.toml. The reader is a network engineer, sysadmin or SRE who knows
the English terms and uses many of them in French. Write for them, not word for word: a French technical writer's
sentence, vouvoiement throughout, facts exactly as in the English source.

## Never translated

- Product and company names: MyXterm, MobaXterm, Mobatek, PuTTY, SecureCRT, VanDyke, Termius, Royal TS / TSX,
  Remote Desktop Manager, Devolutions, Tabby, Xshell, NetSarang, OpenSSH, GitHub (GitHub Releases, GitHub Actions,
  GitHub Discussions), Homebrew, MacPorts, Remmina, FreeRDP, TigerVNC, RealVNC, TightVNC, UltraVNC, 1Password,
  Bitwarden, KeePassXC, GNOME Keyring, KWallet, Secret Service, Wine, PlayOnMac, CrossOver, Zed, GPUI, Rust,
  JetBrains Mono, Windows App (Microsoft's RDP client), Microsoft Remote Desktop.
- Protocols and standards: SSH, SFTP, FTP/FTPS, Telnet, RDP, VNC, mosh, SOCKS, X11, Wayland, Vulkan, Direct3D, D-Bus,
  OSC 7, MFA, keyboard-interactive, ProxyJump, ed25519, SHA-256, DCO, CI, GPU, CLI.
- Environment tags as the app shows them: PROD, STG, LAB (in running text "staging" and "lab" are fine).
- Everything in `<code>`, `<kbd>`, `<pre>`: commands, paths, file names, keys, package names, feature IDs (APP-102).
  Keys stay as printed on the site (Ctrl, Shift, Alt, Insert), not Maj/Inser, because the app shows them so.
- Licence names: Apache-2.0, Apache License 2.0, MIT. Edition names as the vendor writes them: Home, Professional,
  Starter, Pro, Team, Business, Enterprise, Single User, Solo.
- **The app's own UI labels**, because the app interface is in English: Hosts page, Sessions sidebar, Files dock,
  Commander, "Connect to PROD", menu commands (File → Import MobaXterm Sessions), "Run on N hosts". Name the place
  in French around them: « la page Hosts », « le dock Files », « la barre latérale Sessions ».
- Third-party UI labels: give the French label the reader sees on a French system, then the English one in
  parentheses at the first step: « Informations complémentaires » (More info), « Exécuter quand même » (Run anyway),
  « Ouvrir quand même » (Open Anyway), Réglages Système → Confidentialité et sécurité, « Toujours autoriser »
  (Always Allow), « Extraire tout » (Extract All), Gestionnaire d'identification, Informations d'identification
  Windows, Trousseaux d'accès, trousseau « session » (login keychain), Connexion Bureau à distance, Partage d'écran,
  Corbeille, menu Démarrer, « Développement Desktop en C++ » (Desktop development with C++), « Windows a protégé
  votre ordinateur », « Éditeur inconnu ».
- Plates on the site: PREVIEW and RC1 stay (PREVIEW matches the preview-… release tags; RC1 is the release-candidate plate since 2026-12-03, replacing PRE-ALPHA).

## Established French technical terms

| English | French |
|---|---|
| SSH client | client SSH |
| SFTP client | client SFTP |
| connection manager | gestionnaire de connexions (SSH connection manager: gestionnaire de connexions SSH) |
| SSH manager | gestionnaire SSH |
| MobaXterm alternative | alternative à MobaXterm |
| free, open-source | gratuit et open source (not « libre » alone, which readers may take as a licence statement) |
| release candidate | version candidate (release candidate, RC) ; « en version candidate » |
| stable release | version stable |
| code-signed / signed and notarized | signé (signature de code) / signé et notarisé par Apple |
| pre-alpha (only in news posts written before 2026-12-03; never for the current status) | pré-alpha |
| (unsigned) preview build | préversion (non signée) |
| build (noun) | build (le), in CI and release contexts |
| signed release | version signée |
| release (GitHub) | version; « GitHub Releases » stays |
| build from source | compiler depuis les sources; compilation depuis les sources |
| saved hosts / sessions | hôtes / sessions enregistrés |
| tab / tabbed terminals | onglet / terminaux en onglets, terminal à onglets |
| pane / split panes | volet / volets divisés |
| jump host | hôte de rebond |
| hop chain | chaîne de rebonds |
| host key / fingerprint | clé d'hôte / empreinte |
| a changed host key is a hard stop | une clé d'hôte modifiée bloque net la connexion |
| host card | fiche d'hôte |
| tunnel | tunnel (tunnel SSH) |
| loopback | boucle locale |
| serial console / port | console série / port série |
| keychain (generic) | trousseau du système |
| macOS Keychain / login keychain | Trousseau macOS / trousseau « session » |
| Windows Credential Manager | Gestionnaire d'identification Windows |
| credentials | identifiants |
| secrets | secrets |
| identity strip | bandeau d'identité |
| environment tag | étiquette d'environnement |
| production (hosts) | production, hôtes de production |
| paste guard | protection du collage |
| scrollback | historique de défilement |
| command palette | palette de commandes |
| verified transfers | transferts vérifiés |
| telemetry | télémétrie |
| paid edition | édition payante |
| licence key | clé de licence |
| issue (GitHub) | ticket; the footer link keeps « Tickets » |
| release notes | notes de version |
| changelog (vendor's) | journal des modifications |
| demo mode / synthetic demo data | mode démo / données de démonstration fictives |
| partial / planned (status badge) | partiel / prévu (badge form, not agreed) |
| analytics | analyse d'audience |

## Phrases to avoid

On the comparison pages and everywhere else (the English rules in website/README.md apply in every language):

- « MobaXterm gratuit », « version gratuite de MobaXterm » (MyXterm is not a version of MobaXterm), « clone de
  MobaXterm », « MobaXterm 2 », « MobaXterm pour Mac/Linux » as a description of MyXterm. Allowed:
  « alternative à MobaXterm pour Mac », and the question « Existe-t-il un MobaXterm pour Mac ? » answered with the
  sourced fact.
- « le meilleur », « le plus rapide », « n° 1 », « professionnel » as a claim, any claim the English page does not
  make.
- Anything about how the text was produced.
- Franglais where French is normal: « downloader » (write « télécharger »), « features » in running text (write
  « fonctions »), « settings » (write « réglages »). Established loanwords stay: build, commit, push, pull request,
  shell, plugin, snippet, workflow, cloud.

The `banned` list in website/i18n/fr.toml enforces the first two groups; `keep` lists the names that must survive.

## Typography

- Quotes « … » with a no-break space inside (inner “…”); `<q>` elements get French quotes from `lang="fr"`
  automatically, so don't add « » inside them.
- A no-break space before : ; ! ? and », and after «. The catalog stores them as the U+00A0 character.
- Apostrophe ’ (U+2019) in running text.
- Numbers: 10 000 (no-break space), 9,9 Mo, 360 s; dates 28/11/2026 (long form 28 novembre 2026); prices with the
  unit after the number: 10 $, 65 €.
- Vouvoiement throughout (vous, votre, vos); imperatives in the vous form (« Téléchargez », « Vérifiez »).
