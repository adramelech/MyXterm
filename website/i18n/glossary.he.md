# Hebrew glossary for myxterm.org/he/

For translators and reviewers of website/i18n/he.toml. The reader is an Israeli network engineer, sysadmin, SRE or
security engineer who reads English documentation all day and mixes English terms into Hebrew speech and writing. Write
for them, not word for word: the sentence a Hebrew technical writer would write, facts exactly as in the English source.
Right-to-left page; the build isolates Latin runs in `<bdi dir="ltr">`, so never add direction marks.

Sources opened (plain text only): KDE Konsole `po/he/konsole.po` (github.com/KDE/konsole), GNOME Terminal `po/he.po`
and VTE `po/he.po` (gitlab.gnome.org), Mozilla Firefox Hebrew localization `preferences.ftl`
(github.com/mozilla-l10n/firefox-l10n). Microsoft's Windows Terminal has no Hebrew `.resw`, `microsoft/vscode-loc` has
no Hebrew pack and learn.microsoft.com has no Hebrew locale (it serves English), so Microsoft Hebrew usage (לשונית,
הפעלה, הגדרות, העתקה, הדבקה, מסוף, תיקייה, סיסמה) is taken from the Konsole/GNOME files, which follow it, and from
Israeli technical writing (Geektime, Israeli sysadmin blogs), which keeps the English term for most infrastructure
words.

## Register

- Neutral, direct, second person addressed in the masculine-plural-free form: prefer impersonal or infinitive
  constructions ("לחצו", "פתחו", plural imperative, which reads as gender-neutral) over "אתה/את". Use the plural
  imperative for instructions: "הורידו", "הריצו", "בחרו". Avoid "אתם" unless needed.
- Short sentences. Technical English words that Israeli engineers say aloud stay in Latin script (see below); do not
  invent Hebrew calques for them.
- No claims the English page does not make ("הטוב ביותר", "המהיר ביותר", "מס' 1", "מקצועי" as a boast).
- Nothing about how the text was produced.

## Quotes and punctuation

- Quotes: `”…”` (plain `"…"` is also normal in Hebrew; use the same style everywhere), inner `’…’`.
- Hebrew uses Latin punctuation: `, . : ; ? !`. Use the maqaf `־` only inside fixed Hebrew compounds (e.g. "בין־לאומי"),
  never around English terms: write "לקוח SSH", "ללא חשבון", "קוד פתוח".
- Prefixes (ה, ב, ל, מ, ו, ש, כ) attach to English terms with a maqaf: "ה־SSH", "ב־Windows", "ל־macOS", "מ־GitHub",
  "וה־SFTP". Always use the maqaf `־` (U+05BE) between a Hebrew prefix and a Latin word, never a bare hyphen-minus.
  Before a word in `<code>`, `<kbd>` or a number keep the same form ("ב־`ssh`").
- Final-form letters and niqqud: no niqqud. Spelling is "ktiv male" (full spelling, as Wikipedia and Israeli tech
  media write).
- Acronyms with Hebrew gershayim are not used; write "SSH", not "ס.ס.ה".

## Digits

Western digits 0-9 everywhere. Decimal separator and thousands separators as in the English source (9.9 MB, 10,000).
Dates in running text: `28 בנובמבר 2026` (long), `28.11.2026` (short). Prices as the vendor publishes them ($10, €65).
Units stay Latin (MB, GB, ms, Hz).

## Never translated

- Product and company names: MyXterm, MobaXterm, Mobatek, PuTTY, SecureCRT, VanDyke, Termius, Royal TS / TSX, Remote
  Desktop Manager, Devolutions, Tabby, Xshell, NetSarang, OpenSSH, GitHub (GitHub Releases, GitHub Actions, GitHub
  Discussions), Homebrew, MacPorts, Remmina, FreeRDP, TigerVNC, RealVNC, TightVNC, UltraVNC, 1Password, Bitwarden,
  KeePassXC, GNOME Keyring, KWallet, Secret Service, Wine, PlayOnMac, CrossOver, Zed, GPUI, Rust, JetBrains Mono,
  Windows, macOS, Linux, Windows App.
- Protocols and standards: SSH, SFTP, FTP/FTPS, Telnet, RDP, VNC, mosh, SOCKS, X11, Wayland, Vulkan, Direct3D, D-Bus,
  OSC 7, MFA, keyboard-interactive, ProxyJump, ed25519, SHA-256, DCO, CI, GPU, CLI, TCP, UDP, IPv4, IPv6, VPN, DNS.
- Environment tags as the app shows them: PROD, STG, LAB.
- Everything in `<code>`, `<kbd>`, `<samp>`, `<pre>`: commands, paths, file names, keys (Ctrl, Shift, Alt, Insert as
  printed), package names, feature IDs (APP-102), versions.
- Licence names: Apache-2.0, Apache License 2.0, MIT.
- **The app's own UI labels** (the app is English-only): Hosts page, Sessions sidebar, Files dock, Commander, "Connect
  to PROD", menu commands (File → Import MobaXterm Sessions), "Run on N hosts". Write them exactly as the app shows,
  and name the place in Hebrew around them: "הדף Hosts", "סרגל הצד Sessions", "ה־Files dock", "הפקודה File ›
  Import MobaXterm Sessions". Menu paths keep `›` (it mirrors by itself in RTL).
- Third-party UI labels: give the Hebrew label a Hebrew system shows, then the English one in parentheses at the first
  step, e.g. "מידע נוסף" (More info), "הפעל בכל זאת" (Run anyway), "הגדרות מערכת" (System Settings), "פרטיות ואבטחה"
  (Privacy & Security), "מנהל האישורים של Windows" (Windows Credential Manager), "גישה לצרור מפתחות" (Keychain
  Access), "חיבור שולחן עבודה מרוחק" (Remote Desktop Connection), "שיתוף מסך" (Screen Sharing). If unsure how a
  Hebrew system names it, keep the English label alone.
- Plates on the site: PREVIEW and RC1 stay.

## Established terms

Israeli technical writing keeps many English words. Rule used here: keep the English word when Israeli engineers say it
that way (host, session, tunnel, jump host, scrollback is the exception), use Hebrew where it is the normal written
form (לשונית, סיסמה, מפתח, הגדרות, קובץ, תיקייה).

| English | Hebrew |
|---|---|
| SSH client | לקוח SSH |
| SFTP client | לקוח SFTP |
| connection manager | מנהל חיבורים (SSH connection manager: מנהל חיבורי SSH) |
| SSH manager | מנהל SSH |
| terminal / terminal emulator | מסוף / אמולטור מסוף (Terminal as in the app stays "terminal" only in UI labels) |
| MobaXterm alternative | חלופה ל־MobaXterm (title, heading and running text) |
| free, open-source | חינמי ובקוד פתוח (compound: לקוח SSH חינמי בקוד פתוח) |
| open source (noun) | קוד פתוח |
| release candidate | release candidate (RC); "גרסת release candidate" |
| stable release | גרסה יציבה |
| release | גרסה (the GitHub "Release": release) |
| build | build (noun, masculine); "בילד" is not used |
| preview build | גרסת תצוגה מקדימה (unsigned preview build: גרסת תצוגה מקדימה לא חתומה) |
| code-signed / signed and notarized | חתומה דיגיטלית / חתומה ומאושרת ב־Apple (notarized) |
| unsigned | לא חתומה |
| pre-alpha (only in posts before 2026-12-03) | pre-alpha |
| build from source | בנייה מקוד המקור |
| source code | קוד מקור |
| saved hosts / sessions | hosts ו־sessions שמורים (Hosts as app page name stays) |
| session (connection) | session (סשן is not used; for the OS login session: הפעלה) |
| host | host (מארח only in formal explanation) |
| tab / tabbed terminals | לשונית / מסופים בלשוניות |
| pane / split panes | חלונית / חלוניות מפוצלות |
| split view | תצוגה מפוצלת |
| window | חלון |
| sidebar | סרגל צד |
| dock | dock (UI label) |
| jump host | jump host |
| hop chain | שרשרת hops |
| proxy | proxy |
| host key | host key |
| fingerprint | fingerprint (טביעת אצבע only if the English says "fingerprint" of a person) |
| a changed host key is a hard stop | host key ששונה עוצר את החיבור לגמרי |
| tunnel / port forwarding | tunnel / הפניית פורטים (port forwarding) |
| port | פורט |
| serial console / serial port | קונסולה טורית / פורט טורי |
| console | קונסולה |
| keychain (generic) | מאגר הסיסמאות של מערכת ההפעלה (OS keychain) |
| macOS Keychain / login keychain | Keychain של macOS / ה־login keychain |
| Windows Credential Manager | מנהל האישורים של Windows (Windows Credential Manager) |
| credentials | פרטי הזדהות |
| password | סיסמה |
| passphrase | passphrase |
| private key / public key | מפתח פרטי / מפתח ציבורי |
| SSH key | מפתח SSH |
| authentication | אימות |
| secrets | סודות |
| vault (encrypted vault) | כספת (כספת מוצפנת) |
| master password | סיסמה ראשית |
| encryption / encrypted | הצפנה / מוצפן |
| identity strip | פס זהות |
| environment tag | תג סביבה |
| production (hosts) | production, שרתי production |
| staging | staging |
| paste guard | הגנת הדבקה |
| scrollback | היסטוריית גלילה (scrollback in code and UI labels) |
| command palette | לוח פקודות (Command palette as app label) |
| verified transfers | העברות מאומתות |
| file transfer | העברת קבצים |
| file manager / file browser | מנהל קבצים / דפדפן קבצים |
| upload / download (verb) | העלאה / הורדה |
| telemetry | טלמטריה |
| paid edition | מהדורה בתשלום |
| license key | מפתח רישיון |
| license (noun) | רישיון |
| account | חשבון |
| subscription | מנוי |
| issue (GitHub) | issue |
| pull request | pull request |
| release notes | הערות גרסה |
| changelog | changelog (יומן שינויים in running text when the English says "change log") |
| development log | יומן פיתוח |
| roadmap | מפת דרכים (roadmap as page title in UI stays Roadmap) |
| demo mode / synthetic demo data | מצב הדגמה / נתוני הדגמה סינתטיים |
| partial / planned (status) | חלקי / מתוכנן |
| settings | הגדרות |
| import / export | ייבוא / ייצוא |
| profile | פרופיל |
| clipboard | לוח ההעתקה (clipboard when the English means the mechanism) |
| copy / paste | העתקה / הדבקה |
| search | חיפוש |
| shortcut / keyboard shortcut | קיצור דרך / קיצור מקלדת |
| shell | shell |
| command line | שורת פקודה |
| script | סקריפט |
| agent (ssh-agent) | agent (ssh-agent) |
| remote desktop | שולחן עבודה מרוחק |
| remote | מרוחק |
| local | מקומי |
| server | שרת |
| client | לקוח |
| network device / network gear | ציוד רשת |
| router / switch / firewall | ראוטר / סוויץ' / פיירוול |
| legacy (devices, algorithms) | ישן (legacy in "legacy KEX": KEX ישן) |
| key exchange (KEX) | החלפת מפתחות (KEX) |
| cipher | cipher |
| installer / install | מתקין / התקנה |
| package (deb, rpm) | חבילה |
| portable mode | מצב נייד (portable) |
| auto-update / updates | עדכון אוטומטי / עדכונים |
| offline mode | מצב לא מקוון (offline) |
| privacy policy | מדיניות פרטיות |
| security | אבטחה |
| accessibility | נגישות |
| dark / light theme | ערכת נושא כהה / בהירה |
| performance | ביצועים |
| latency | latency (השהיה in non-technical text) |
| bug | באג |
| fix (noun) | תיקון |
| feature | יכולת (feature IDs stay; "פיצ'ר" is not used in headings) |
| release (verb) | פרסום |
| contributor | תורם / תורמת: write "תרומה ל־MyXterm" or "מי שתורם" |
| reviewer | בודק / סוקר: "סקירה", "מי שבודק" |
| native speaker | דובר שפת אם |
| translation | תרגום |

## Phrases to avoid

The English rules in website/README.md apply in every language:

- "MobaXterm חינמי", "גרסה חינמית של MobaXterm", "שיבוט של MobaXterm", "MobaXterm 2", "MobaXterm ל־Mac/Linux" as a
  description of MyXterm. Allowed: "חלופה ל־MobaXterm ל־Mac", and the question "האם יש MobaXterm ל־Mac?" answered with the
  sourced fact.
- "הטוב ביותר", "המהיר ביותר", "מס' 1", "מקצועי" as a claim, and any claim the English page does not make.
- Anything about how the text was produced.
- Machine-translation Hebrew: "בעל" + noun chains, "לאחר מכן" in every sentence, "ניתן ל..." passive everywhere. Prefer
  the active plural imperative for steps and a plain verb for facts.
- Transliterated words where an Israeli engineer says the English one: "סרוור", "פורטאל", "טרמינל" is acceptable in
  speech but write "מסוף" (formal) or "terminal" (when it is the app's label); "קליינט" is never used.

The `banned` list in website/i18n/he.toml enforces the first two groups; `keep` lists the names that must survive.
