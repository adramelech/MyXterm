---
title: "RDP ו־VNC: לשונית RDP מובנית כברירת מחדל, והלקוח של המערכת כשבוחרים בו"
slug: rdp-and-vnc
publish: 2027-03-15
summary: sessions של RDP נפתחים כברירת מחדל בלשונית מובנית של MyXterm, עם לוח העתקה והצמדת אישורים. VNC, וגם RDP אם מעדיפים, נפתחים בלקוח של המערכת.
source: 48e5c561b919
---

מי שמנהל שרתים כמעט אף פעם לא מנהל רק Linux. MyXterm שומר sessions של RDP ו־VNC לצד אלה של SSH. מאז 2 בדצמבר 2026 session של RDP נפתח כברירת מחדל **בתוך לשונית של MyXterm**, כך שב־Mac לא צריך אפליקציה של Microsoft ([#93](https://github.com/adramelech/MyXterm/pull/93)). הלקוח של המערכת עדיין במרחק הגדרה אחת. הפוסט מתאר את המצב ב־RC1, ב־3 בדצמבר 2026, בתוספת התיקונים שבאו אחריו.

## RDP בלשונית, ברירת המחדל

הלשונית מציגה את שולחן העבודה המרוחק עם אותו פס זהות ואותם כללי מקלדת כמו חלונית SSH ([הפוסט הראשון](/news/rdp-in-a-tab)).

- הפרוטוקול מטופל על ידי [IronRDP](https://github.com/Devolutions/IronRDP) בתהליך עזר נפרד לכל לשונית, כך ששרת שמתנהג לא כשורה פוגע בלשונית אחת בלבד.
- MyXterm בודק בעצמו את אישור השרת. בחיבור הראשון רואים אותו ואת ה־fingerprint שלו (SHA-256) לפני שנשלח משהו; לאחר מכן הוא מוצמד, ואישור ששונה עוצר את החיבור לגמרי.
- Windows מבצע כניסה באמצעות Network Level Authentication (NLA). שרתים ללא NLA, כמו xrdp, עובדים גם הם: בפעם הראשונה כרטיס שואל לפני ששולחים סיסמה על גבי TLS בלבד. Standard RDP Security הישן לא מוצע אף פעם ([#28](https://github.com/adramelech/MyXterm/pull/28)).
- צינור הגרפיקה שבו משתמשים שרתי Windows ו־GNOME חדשים נתמך, עם חזרה לגרפיקת bitmap ישנה. H.264 לא נבנה.
- טקסט וקבצים עוברים בשני הכיוונים דרך לוח ההעתקה ([#74](https://github.com/adramelech/MyXterm/pull/74)); מאז RC1, קבצים גדולים מציגים התקדמות או מסבירים למה נכשלו ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- שני sessions לאותו host בפורטים שונים נפתחים בלשוניות נפרדות ([#100](https://github.com/adramelech/MyXterm/pull/100)). אחרי RC1, שולחן העבודה גם מצויר מחדש לאחר שינוי גודל ([#97](https://github.com/adramelech/MyXterm/pull/97)), ושמות משתמש עם רווחים עובדים ([#117](https://github.com/adramelech/MyXterm/pull/117)).

נבדק ידנית מ־macOS מול Windows Server 2022, וב־CI מול xrdp, כולל שינויי גודל. עדיין אין: שיתוף כוננים ומדפסות, שמע, ריבוי מסכים, RD Gateway וחיבור מחדש אוטומטי.

## הלקוח של המערכת, כשבוחרים בו

**Settings → Remote desktop → RDP client** מחליף בין Built-in ל־System app, ולכל session יש **Open in** משלו. session שעובר דרך tunnel של SSH משתמש תמיד בלקוח של המערכת, כי הלשונית עדיין לא יכולה להשתמש ב־tunnel. VNC נפתח תמיד בצופה של המערכת; עדיין אין VNC מובנה.

| | RDP | VNC |
|---|---|---|
| macOS | Windows App דרך קובץ `.rdp` זמני; FreeRDP מ־Homebrew אם לא מותקנת אפליקציה של Microsoft | Screen Sharing (`vnc://`) |
| Windows | `mstsc.exe` | TigerVNC, RealVNC, TightVNC או UltraVNC |
| Linux | Remmina או FreeRDP | `vncviewer` או Remmina |

אם נבחרה אפליקציית מערכת ואף אחת לא מותקנת, session ישיר של RDP נפתח בלשונית במקום זאת, עם הערה.

**סיסמה לא נכתבת ולא מועברת ללקוח אף פעם.** קובץ ה־`.rdp` מכיל רק את הכתובת, שם המשתמש ומצב המסך. הוא נמצא בתיקייה פרטית (0700, הקובץ 0600) ונמחק אחרי ההפעלה ([86c81bb](https://github.com/adramelech/MyXterm/commit/86c81bb)). sessions של production דורשים פתיחה שנייה. ההפעלות ב־Windows וב־Linux מכוסות בבדיקות יחידה של הארגומנטים שנוצרים, ועדיין לא נבדקו על מכונות אמיתיות.

ספרו לנו מה עובד מול השרתים שלכם ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
