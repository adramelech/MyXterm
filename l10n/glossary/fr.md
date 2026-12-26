# French (fr) app glossary

Status: machine draft, researched against public French UIs. Not reviewed by a native speaker (see `fr-open-questions.md`). Target: French as used in France (fr-FR), for network engineers, sysadmins and SREs who know the English terms. Where this file disagrees with `website/i18n/glossary.fr.md`, the app wins; the differences are listed under "website must follow" in `fr-open-questions.md`.

## Conventions

- **Register:** vouvoiement throughout (vous, votre, vos). Labels, buttons and menu items use the bare infinitive or a noun ("Enregistrer", "Nouvel onglet", "Paramètres"); sentences that address the reader use the vous-imperative ("Choisissez…", "Appuyez sur…", "Comparez…"). Source: Microsoft French style guide (section 2.2: address the user directly in the second person; sentence-style capitalization; infinitive for commands in the UI).
- **Quotes:** « … » with a no-break space (U+00A0) after « and before ». Punctuation that is not part of the quoted text stays outside. A quote inside « … » uses English “…”. No ASCII `"` at the outer level. Source: Microsoft French style guide, "Quotation mark".
- **Spaces before punctuation:** a no-break space (U+00A0) before `:` `;` `?` `!` and `%`; a no-break space as thousands separator and between a number and its unit (`1 Mo`, `5 s`, `{loss} %`). No space before an ellipsis character `…`, none before `,` `.`. Source: Microsoft French style guide, "Nonbreaking space".
- **Apostrophe:** typographic ’ (U+2019) everywhere in running text, never ASCII `'`. Source: Microsoft French style guide examples.
- **Ellipsis:** the single character `…`, no space before it ("Paramètres…", "Connecter…").
- **Semicolons:** the Microsoft guide advises two short sentences instead of a semicolon. The draft uses 188 semicolons, mostly in long safety and error texts. They were kept so that no safety wording was restructured (see open question 17); new text should prefer a period.
- **Capitalization:** sentence case for buttons, menu items, titles and settings ("Nouvel onglet", not "Nouvel Onglet"); only the first word and proper nouns are capitalized. Month abbreviations are lower case with a period ("nov.", "sept."; "mars" and "mai" are not abbreviated). Accents are kept on capitals ("À propos", "Équipement"). Source: Microsoft French style guide 4.1.5.
- **Numbers and units:** decimal comma; `Mo` and `Go` for decimal bytes, `Mio` for MiB (binary); `s`, `min`, `h` for time. For example: `p. ex.` in placeholders and hints, "par exemple" in running sentences, never "par ex." and never "e.g."; `etc.` is not followed by an ellipsis.
- **Gender and number:** the catalog is written so that placeholders do not need agreement ("{n} onglets", "Supprimer {what}"). Where a count can be one, the message is a plural entry (`tgt_one`, `tgt_other`). The draft sets `tgt_many` equal to `tgt_other` (see open question 15).
- **Loanwords kept:** established technical words stay as used by French engineers: shell, proxy, keepalive (the SSH option name), prompt only as "invite", and the protocol and product names below. "Build" is never used in the UI (write "version"); "log" is always "journal".
- **Key names stay English** exactly as printed in the app's shortcut hints (`Ctrl`, `Shift`, `Alt`, `Enter`, `Esc`, `Delete`, `Tab`, `Insert`, `PgUp`/`PgDn`, `Caps Lock`), the same as the website glossary. Only "Espace" is spelled out in French. Microsoft's guide prefers "Entrée / Échap / Suppr / Maj" for French keyboards, but the hints must match the printed legend. `Enter` (a key) and "entrée" (an entry, as in a KeePassXC database entry) are different words.
- **Never translated:** MyXterm, SSH, SFTP, SCP, RDP, VNC, Telnet, Mosh, SOCKS, X11, ProxyJump, OpenSSH, PuTTY, MobaXterm, SecureCRT, TigerVNC, RealVNC, TightVNC, UltraVNC, FreeRDP, Remmina, Windows App, 1Password, Bitwarden, KeePassXC, Homebrew, MacPorts, Flatpak, AppImage, XQuartz, Pageant, known_hosts, authorized_keys, PEM, TLS, NLA, SHA-1/SHA-256, ANSI, ZMODEM, Wake-on-LAN, keyboard-interactive, the PROD / STG / LAB / ADMIN plates, and every `{placeholder}`, `\n`, file name and command line. Consistent with the "Never translated" section of the website glossary. Third-party UI that the user sees in French on their system keeps its French name (Partage d’écran, Connexion Bureau à distance, Bloc-notes, Finder stays Finder).

## Sources

Only pages that were actually opened (plain text, .po, .resw, .json, HTML or PDF read as text):

- **MS-Style** = Microsoft French (France) Style Guide, https://aka.ms/french-france-styleguide (resolves to https://download.microsoft.com/download/3b118cfd-a071-48aa-8c01-b49bc14fd38c/fra-fra-StyleGuide.pdf); index page https://learn.microsoft.com/en-us/globalization/reference/microsoft-style-guides . Read: voice, capitalization, punctuation, quotation marks, nonbreaking spaces, semicolons, keyboard keys.
- **WT** = Windows Terminal fr-FR `Resources.resw` and the en-US counterparts, `https://raw.githubusercontent.com/microsoft/terminal/main/src/cascadia/{TerminalApp,TerminalConnection,TerminalControl,TerminalSettingsEditor,TerminalSettingsModel,UIHelpers,CascadiaPackage}/Resources/fr-FR/Resources.resw`.
- **VSC** = VS Code French language pack, https://raw.githubusercontent.com/microsoft/vscode-loc/main/i18n/vscode-language-pack-fr/translations/main.i18n.json (French strings only: the match is on the French wording and the English message key, so it shows the term is used, not a one-to-one pair).
- **Konsole** = https://invent.kde.org/utilities/konsole/-/raw/master/po/fr/konsole.po
- **GNOME-T** = GNOME Terminal, https://gitlab.gnome.org/GNOME/gnome-terminal/-/raw/master/po/fr.po
- **Remmina** = https://gitlab.com/Remmina/Remmina/-/raw/master/po/fr.po
- **FileZilla** = https://sources.debian.org/data/main/f/filezilla/3.72.1-1/locales/fr.po
- **MS-Learn** = https://learn.microsoft.com/fr-fr/windows-server/administration/openssh/openssh_overview , .../openssh_keymanagement , .../openssh_server_configuration , https://learn.microsoft.com/fr-fr/azure/virtual-desktop/users/connect-remote-desktop-client (French text; the table cites it when the term appears there).
- **Website** = `website/i18n/glossary.fr.md` in this repository.
- **Not read:** WinSCP (only distributed as a zip/DLL, skipped on instruction), Apple support pages and the Apple French style guide, PuTTY/KiTTY French ports, the FileZilla GitLab repository (the Debian mirror was used instead). Terms with an empty Sources cell are project conventions: no opened source translates them.

## Terms

| English | Chosen | Rejected | Sources | Note |
|---|---|---|---|---|
| session | session |  | MS-Learn | Saved connection definition and its live instance. |
| saved session | session enregistrée | session sauvegardée |  | Enregistrer for save everywhere. |
| tab | onglet |  | Konsole, GNOME-T, FileZilla, WT |  |
| pane | volet | panneau, fenêtre, cadre | FileZilla, WT | Matches Windows Terminal (volet). Never panneau: that is panel. |
| panel (Files panel) | panneau | volet | Konsole, VSC | A docked area of the window, not a split of the terminal. |
| split (verb) | fractionner | diviser, scinder | WT | Windows Terminal and VS Code use fractionner. Website glossary says diviser: it must follow the app. |
| window | fenêtre |  | Konsole, GNOME-T, WT, MS-Learn |  |
| workspace | espace de travail | espace | WT, VSC | Saved set of tabs and splits. |
| sidebar | barre latérale | panneau latéral | VSC |  |
| tab strip / tab bar | barre d’onglets | bande d’onglets | Konsole, GNOME-T, WT, VSC |  |
| command bar | barre de commandes |  |  |  |
| identity strip | bandeau d’identité | barre d’identité |  | Non-hideable strip showing host and identity (UI_SPEC). |
| card | carte | fiche |  | In-pane panel for host-key, sign-in and error prompts. Not fiche. |
| session tree | arborescence des sessions |  |  | Virtualised sidebar tree. |
| template | modèle | gabarit | Remmina, VSC, MS-Learn |  |
| Commander | Commander |  |  | Product feature name: not translated. |
| host | hôte | machine, serveur | Konsole, FileZilla, MS-Learn | Remote machine in a saved session. |
| known hosts | hôtes connus |  | VSC |  |
| host key | clé d’hôte | clef d’hôte | VSC, MS-Learn | clé, not clef (Microsoft, Konsole). |
| jump host | hôte de rebond | hôte de saut, bastion |  | Bastion is allowed as a description only. |
| server | serveur |  | Konsole, Remmina, FileZilla, VSC, MS-Learn |  |
| remote (adj.) | distant | à distance | Konsole, GNOME-T, Remmina, FileZilla, VSC, MS-Learn |  |
| remote computer | ordinateur distant | machine distante |  |  |
| local | local |  | GNOME-T, Remmina, FileZilla, VSC, MS-Learn |  |
| computer | ordinateur | machine, PC | FileZilla, VSC, MS-Learn | PC only in the WSL message that names Windows PCs. |
| device (network device) | appareil | équipement, périphérique | Remmina, VSC | appareil for the device a user connects to; équipement in running text about network gear (équipement réseau). |
| connection | connexion |  | Konsole, Remmina, FileZilla, VSC, MS-Learn |  |
| connect | connecter | se connecter, connexion | MS-Learn | Button and menu verb: Connecter, series with Déconnecter and Reconnecter. Se connecter is kept for Sign in (another button in the same file). |
| disconnect | déconnecter | se déconnecter | Remmina | Transitive: it acts on a pane or session; matches the confirmation questions (Déconnecter « x » ?). |
| reconnect | reconnecter | se reconnecter | Remmina, FileZilla |  |
| sign in | se connecter | s’identifier | MS-Learn | Pairs with Connecter: different button, different verb form. |
| authentication | authentification |  | Remmina, FileZilla, WT, VSC, MS-Learn |  |
| NLA (Network Level Authentication) | NLA (authentification au niveau du réseau) |  |  | Acronym kept. |
| forward / port forward | redirection | transfert de port, redirection de port | Remmina | Microsoft uses redirection (de port) for SSH forwards. |
| agent forwarding | redirection d’agent |  |  |  |
| tunnel | tunnel |  | Remmina, MS-Learn |  |
| listener | écouteur réseau | écoute (nom), serveur d’écoute |  |  |
| proxy | proxy | serveur mandataire, mandataire | Remmina, FileZilla | FileZilla (old) says serveur mandataire; Microsoft and the whole catalogue say proxy. |
| loopback | boucle locale |  |  |  |
| port | port |  | Konsole, FileZilla |  |
| address | adresse |  | FileZilla, MS-Learn |  |
| network | réseau |  | Remmina, FileZilla, VSC |  |
| network gear / device | équipement réseau | matériel réseau |  |  |
| serial port | port série |  | Konsole, Remmina, FileZilla, VSC |  |
| baud rate | débit en bauds | vitesse |  |  |
| Wake-on-LAN | Wake-on-LAN | réveil sur réseau local |  | Technology name kept. |
| magic packet | paquet magique |  |  |  |
| keepalive | keepalive | maintien de connexion | Remmina | Protocol option name kept when it names the SSH option. |
| timeout | délai d’expiration | délai d’attente (FileZilla), timeout | FileZilla, VSC | délai de connexion for connect timeout. |
| compression | compression |  | Remmina, FileZilla |  |
| key exchange | échange de clés |  |  |  |
| algorithm | algorithme |  | Remmina, FileZilla, VSC, MS-Learn |  |
| cipher | chiffrement |  | Remmina, FileZilla, MS-Learn |  |
| legacy | hérité | ancien, obsolète | GNOME-T, FileZilla, WT, VSC | Used for legacy algorithms and legacy graphics. |
| encrypted | chiffré | crypté | Remmina, FileZilla, MS-Learn | Never crypté. |
| unencrypted | non chiffré | en clair, non crypté | FileZilla | en clair kept for the sentence Peut être envoyé en clair and plain-text terminal. |
| password | mot de passe |  | Remmina, FileZilla, VSC, MS-Learn |  |
| passphrase | phrase secrète | phrase de passe, mot de passe de clé | FileZilla, VSC, MS-Learn | phrase secrète in MS Learn OpenSSH pages and FileZilla. |
| credential | identifiant | informations d’identification | Remmina, VSC, MS-Learn | Named, reusable login + secret. Short form chosen for the UI (Microsoft prefers informations d’identification in prose). |
| secret | secret |  | Remmina, VSC |  |
| key (SSH) | clé | clef | Konsole, VSC, MS-Learn | clé: Microsoft, Konsole. |
| private key | clé privée |  | Konsole, VSC, MS-Learn |  |
| public key | clé publique |  | MS-Learn |  |
| key (keyboard) | touche | clé |  | Physical key; the key names themselves stay English (Ctrl, Shift, Alt, Enter, Esc, Delete, Tab). |
| fingerprint | empreinte | empreinte digitale | Remmina, FileZilla, VSC | Visual Studio Code uses empreinte digitale; the short form is enough for a key or certificate hash. |
| certificate | certificat |  | Remmina, FileZilla, VSC |  |
| trust (verb) | faire confiance | approuver | FileZilla | Verb for the user decision; matches FileZilla. |
| trusted | approuvé | de confiance, fiable | VSC | Adjective for stored trust; exception: Trusted X11 = X11 de confiance (OpenSSH term). |
| untrusted | non approuvé |  | VSC |  |
| agent (SSH agent) | agent |  | Remmina, VSC, MS-Learn |  |
| keychain / keyring | trousseau | porte-clés | VSC |  |
| vault | coffre |  |  |  |
| credential store | magasin d’identifiants |  | FileZilla, VSC |  |
| password manager | gestionnaire de mots de passe |  |  |  |
| plate (PROD / STG / LAB / ADMIN marker) | étiquette | plaque | Konsole, Remmina, VSC | The plate texts PROD, STG, LAB, ADMIN stay as shown. |
| user | utilisateur |  | Remmina, MS-Learn |  |
| user name | nom d’utilisateur |  | Konsole, Remmina, FileZilla, VSC, MS-Learn |  |
| login (account name) | nom de connexion | login | MS-Learn | Never the English word login in running text; the key name in shell commands is unchanged. |
| administrator | administrateur |  | FileZilla, WT, VSC, MS-Learn |  |
| administrator rights | droits d’administrateur | privilèges |  |  |
| file | fichier |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC, MS-Learn |  |
| Files (panel name) | Fichiers |  | FileZilla, MS-Learn | Panel name kept capitalised in running text. |
| folder | dossier | répertoire | Konsole, Remmina, FileZilla, WT, VSC, MS-Learn | répertoire only where the source says directory. |
| directory | répertoire |  | GNOME-T, FileZilla, WT, VSC, MS-Learn |  |
| path | chemin |  | FileZilla, WT, VSC, MS-Learn |  |
| hidden files | fichiers masqués | fichiers cachés | Konsole, Remmina, FileZilla, WT, VSC | masqué agrees with the Hide/Show verbs. |
| upload | téléverser | envoyer, charger | Remmina, FileZilla | FileZilla uses Téléverser/Envoyer; catalogue uses téléverser for upload only. Envoyer stays for send (ZMODEM, clipboard). |
| download | télécharger |  | Remmina, FileZilla, VSC, MS-Learn |  |
| send | envoyer |  | Remmina |  |
| transfer | transfert |  | Remmina, FileZilla, MS-Learn |  |
| overwrite | écraser | remplacer | Remmina | Destructive wording kept distinct from replace (FileZilla Remplacer, Remmina Écraser). |
| replace | remplacer | écraser |  |  |
| skip | ignorer | passer, sauter | FileZilla, MS-Learn | FileZilla. |
| keep both | conserver les deux | garder les deux |  |  |
| rename | renommer |  | Konsole, GNOME-T, FileZilla |  |
| delete | supprimer | effacer | Konsole, GNOME-T, Remmina, FileZilla, WT, MS-Learn | effacer only for clear screen/scrollback. |
| remove | retirer | supprimer | Konsole, Remmina, FileZilla, MS-Learn | retirer for taking out of a list; supprimer for destroying data. |
| move | déplacer |  | WT, VSC |  |
| copy | copier |  | Konsole, GNOME-T, Remmina, WT, MS-Learn |  |
| paste | coller |  | GNOME-T, Remmina, WT |  |
| clipboard | presse-papiers | presse-papier | Konsole, WT, VSC | Invariable in the plural spelling. |
| duplicate | dupliquer |  | Remmina, FileZilla, WT, VSC |  |
| permissions (file) | permissions | droits d’accès | Remmina, FileZilla, VSC | droits d’administrateur for admin rights only. |
| owner | propriétaire |  | FileZilla, VSC |  |
| group (file group) | groupe |  | Konsole, Remmina, MS-Learn |  |
| hidden / show in folder | afficher dans le dossier |  |  |  |
| trash / recycle bin | corbeille |  | VSC |  |
| SFTP / SCP | SFTP / SCP |  | Remmina, FileZilla, MS-Learn | Protocol names kept. |
| snapshot | instantané |  | VSC |  |
| queue | file d’attente |  | FileZilla, VSC |  |
| save | enregistrer | sauvegarder | Konsole, GNOME-T, Remmina, WT | Microsoft style guide: enregistrer. |
| cancel | annuler |  | Konsole, GNOME-T, Remmina, FileZilla, WT |  |
| close | fermer |  | Remmina, FileZilla, WT |  |
| quit | quitter |  | Remmina, WT, MS-Learn |  |
| open | ouvrir |  | FileZilla, MS-Learn |  |
| edit | modifier | éditer | Remmina, WT, MS-Learn |  |
| add | ajouter |  | Konsole, Remmina, FileZilla, WT, MS-Learn |  |
| new | nouveau / nouvelle |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC |  |
| filter | filtrer |  | Konsole, Remmina, FileZilla, WT, VSC |  |
| search | rechercher | chercher | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC |  |
| find | rechercher | trouver | GNOME-T, Remmina, WT, VSC | Same verb as search. |
| settings | paramètres | réglages, configuration, options | FileZilla, WT, MS-Learn | Windows Terminal, Visual Studio Code and FileZilla; réglages only for macOS Réglages Système. |
| preferences | préférences |  | GNOME-T, Remmina, VSC | The stored file. |
| default | par défaut | défaut | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC, MS-Learn |  |
| option | option |  | GNOME-T, FileZilla, MS-Learn |  |
| turn on / enable | activer |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC |  |
| turn off / disable | désactiver |  | Konsole, Remmina, FileZilla, WT |  |
| on / off (state) | activé / désactivé |  | Remmina, MS-Learn |  |
| retry | réessayer | relancer |  | Retry and Try again are the same button: Réessayer. |
| try again | réessayer |  | VSC |  |
| reset | réinitialiser |  | Konsole, GNOME-T, Remmina, FileZilla, WT |  |
| revert | revenir en arrière | annuler les modifications |  | Update rollback. |
| undo | annuler |  |  | Undo toast action. |
| confirm | confirmer |  | Konsole, Remmina, FileZilla |  |
| update (noun) | mise à jour |  | Konsole, Remmina, VSC, MS-Learn |  |
| version | version | build | GNOME-T, Remmina, FileZilla, WT, MS-Learn | build never used. |
| install | installer |  | Remmina, FileZilla, WT, VSC, MS-Learn |  |
| restart | redémarrer | relancer | WT, VSC |  |
| check for updates | rechercher des mises à jour | vérifier les mises à jour | FileZilla, VSC |  |
| portable mode | mode portable |  | FileZilla, WT |  |
| import | importer |  | Remmina, FileZilla |  |
| export | exporter |  | GNOME-T, Remmina, FileZilla, WT, VSC |  |
| lock / unlock | verrouiller / déverrouiller |  | Remmina |  |
| pin | épingler |  |  |  |
| report (crash) | rapport |  | Remmina, FileZilla, VSC, MS-Learn |  |
| conflict | conflit |  | VSC, MS-Learn |  |
| recent | récent |  | Remmina, VSC |  |
| selection | sélection |  | Konsole, Remmina, FileZilla, WT, VSC, MS-Learn |  |
| terminal | terminal |  | Konsole, GNOME-T, Remmina, WT, VSC |  |
| shell | shell | interpréteur de commandes | GNOME-T, Remmina, VSC, MS-Learn |  |
| prompt (shell prompt) | invite | prompt | Konsole, FileZilla, WT, VSC, MS-Learn |  |
| command | commande |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC, MS-Learn |  |
| output | sortie |  | Konsole, GNOME-T, Remmina, WT, VSC, MS-Learn |  |
| line | ligne |  | Konsole, GNOME-T, FileZilla, WT, VSC, MS-Learn |  |
| character | caractère |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC, MS-Learn |  |
| scrollback | historique de défilement | tampon de défilement | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC |  |
| clear | effacer |  | Konsole, GNOME-T, Remmina, FileZilla, WT |  |
| log (noun) | journal | log | Remmina, FileZilla, VSC, MS-Learn | Session logs. |
| logging | journalisation |  | Remmina, FileZilla, VSC, MS-Learn |  |
| audit record | journal d’audit |  | Remmina |  |
| timestamp | horodatage |  | FileZilla, VSC |  |
| font | police |  | Konsole, GNOME-T, Remmina, WT, VSC |  |
| font size | taille de police |  | WT, VSC |  |
| zoom in | zoom avant | zoomer | GNOME-T, VSC |  |
| zoom out | zoom arrière | dézoomer | GNOME-T, VSC |  |
| colour scheme | modèle de couleurs | jeu de couleurs, schéma de couleurs, thème de couleurs | Konsole, WT | Windows Terminal and Konsole say modèle de couleurs. |
| theme | thème |  | GNOME-T, Remmina, FileZilla, VSC, MS-Learn |  |
| dark / light | sombre / clair |  | GNOME-T, WT, MS-Learn |  |
| contrast (high contrast) | contraste élevé |  | VSC, MS-Learn |  |
| bell | cloche | bip, sonnerie | Konsole, WT, VSC | Windows Terminal, Konsole, Visual Studio Code. |
| cursor | curseur |  | Konsole, GNOME-T, Remmina, WT, VSC |  |
| mouse wheel | molette |  | Konsole |  |
| right click | clic droit |  | Konsole, FileZilla, VSC |  |
| shortcut | raccourci |  | Konsole, GNOME-T, Remmina, WT, VSC |  |
| keyboard | clavier |  | Konsole, GNOME-T, Remmina, WT, VSC |  |
| input (typing) | saisie | entrée | Konsole, Remmina, WT, VSC | entrée only for the Enter key or an entry. |
| multi-input | saisie multiple | multisaisie |  |  |
| terminal type | type de terminal |  | VSC |  |
| break (serial) | BREAK | interruption |  | Serial BREAK signal kept in capitals. |
| screen | écran |  | Remmina, WT, VSC |  |
| environment (PROD/STG/LAB) | environnement |  | Konsole, GNOME-T, WT, VSC, MS-Learn |  |
| label | étiquette | tag, libellé | Remmina, VSC |  |
| production-like | de type production |  |  |  |
| canary | canari |  |  |  |
| engine (SSH engine) | moteur |  | VSC | Built-in SSH engine = moteur SSH intégré. |
| built-in | intégré |  | Konsole, WT, VSC, MS-Learn |  |
| embedded | intégré | embarqué | Konsole, VSC, MS-Learn |  |
| client | client |  | Remmina, VSC, MS-Learn |  |
| viewer (VNC viewer) | visualiseur | afficheur |  |  |
| remote desktop | bureau à distance |  | Remmina | Microsoft. |
| screen sharing (macOS) | Partage d’écran |  |  | macOS app name. |
| program | programme |  | Konsole |  |
| app | app | application | VSC, MS-Learn | Short form in running text; application in formal names (Windows App stays). |
| platform | plateforme |  | VSC, MS-Learn |  |
| telemetry | télémétrie |  | VSC |  |
| strict | strict |  | Remmina, MS-Learn |  |
| name | nom |  | Konsole, Remmina, FileZilla, WT |  |
| notes | notes |  | Remmina, MS-Learn |  |
| keep (verb) | conserver | garder | GNOME-T, FileZilla | One verb for Keep, Keep both, Keep my copy (the draft mixed garder and conserver). |
| discard | abandonner | jeter, supprimer | WT, VSC |  |
| cold tab (restored, not connected) | onglet à froid | onglet froid, onglet en attente |  | Open question: no existing French UI uses it. |
| look-alike character | sosie | caractère homographe, caractère trompeur |  | Open question (Unicode term: homoglyphe). |
| link | lien |  | Konsole, GNOME-T, FileZilla, WT, VSC |  |
| stop | arrêter |  | Konsole, FileZilla |  |
| start | démarrer | lancer | Konsole, Remmina, FileZilla, VSC, MS-Learn | lancer for launching an external program. |
| resume | reprendre |  | Remmina, FileZilla, WT |  |
| pause | mettre en pause | suspendre |  |  |
| show / hide | afficher / masquer | cacher | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC | masquer, never cacher. |
| browse | parcourir |  | Remmina, FileZilla, WT, VSC |  |
| choose / pick | choisir |  | Konsole, Remmina, WT, MS-Learn |  |
| select (verb) | sélectionner |  | Konsole, GNOME-T, Remmina, FileZilla, WT, MS-Learn |  |
| type / enter (text) | saisir | taper |  | taper only for what the user types in a terminal. |
| press (a key or button) | appuyer sur | presser |  |  |
| click | cliquer sur |  | Konsole, VSC |  |
| preview (release) | préversion | version préliminaire | WT, VSC |  |
| beta | bêta |  | FileZilla |  |
| severity | gravité | sévérité | VSC |  |
| top level (folder) | premier niveau | racine, niveau supérieur | FileZilla, VSC | One term for the sidebar root (the draft mixed Racine and niveau supérieur). |
| home folder | dossier personnel | répertoire personnel | Remmina |  |
| security update | mise à jour de sécurité |  |  |  |
| eligible | éligible |  | VSC |  |
| waiting | en attente |  | Remmina, VSC |  |
| editor | éditeur |  | Konsole, FileZilla, VSC, MS-Learn |  |
| menu | menu |  | Remmina, VSC, MS-Learn |  |
| dialog | boîte de dialogue | fenêtre de dialogue | GNOME-T, Remmina, FileZilla, WT, VSC |  |
| OK | OK | D’accord, Valider | Remmina, FileZilla, WT |  |
| nothing was sent | rien n’a été envoyé |  |  | Fixed safety phrase after a refused connection. |
| keep working in the terminal | le terminal fonctionne comme d’habitude |  |  | Files failure notes: the terminal is unaffected. |
| text | texte |  | Konsole, GNOME-T, Remmina, WT, VSC, MS-Learn |  |
| system (operating system) | système |  | FileZilla, VSC, MS-Learn | Le système = the operating system; trousseau du système, app du système. |
| size | taille |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC |  |
| list | liste |  | Konsole, FileZilla, VSC, MS-Learn |  |
| empty | vide |  | FileZilla, WT, VSC, MS-Learn |  |
| time | heure / durée | temps | VSC | heure for a clock time (Heure locale). |
| read (verb) | lire |  | FileZilla, VSC, MS-Learn |  |
| changed | modifié | changé | FileZilla, WT, VSC, MS-Learn |  |
| record / recording | enregistrement |  | Remmina, VSC | Also the TLS record (enregistrement TLS). |
| control (verb) | contrôler |  | Konsole, MS-Learn |  |
| type (kind) | type |  | Remmina, FileZilla, VSC, MS-Learn |  |
| total | au total |  |  |  |
| rest / the others | les autres |  | Konsole, FileZilla, WT, VSC, MS-Learn |  |
| never | jamais |  | Konsole, GNOME-T, FileZilla, WT, VSC |  |
| always | toujours |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC, MS-Learn |  |
| sent / send | envoyé / envoyer |  | Konsole, GNOME-T, Remmina, FileZilla, WT, VSC |  |
