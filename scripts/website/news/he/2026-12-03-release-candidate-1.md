---
title: MyXterm 0.1.0 release candidate 1 יצאה
slug: release-candidate-1
publish: 2026-12-03
kind: announcement
summary: ה־release candidate הראשונה, v0.1.0-rc.1: אפליקציית Mac חתומה ומאושרת, חבילות ל־Windows ול־Linux, וכל מה שנוסף מאז 1 בדצמבר.
source: c9dbda3c0002
---

[MyXterm v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1) פורסמה ב־GitHub ב־3 בדצמבר 2026. release candidate היא build שהיינו מפרסמים כ־0.1.0 אם הבדיקות לא ימצאו בעיה חמורה. זו עדיין גרסת pre-release: אין עדיין גרסה יציבה.

## הורדות

| מערכת | קבצים |
|---|---|
| macOS (Apple silicon) | `.dmg`, `.zip`, או `brew install --cask adramelech/tap/myxterm@rc` |
| Windows (x64) | `.msi`, `.zip` נייד |
| Linux (x64) | `.deb`, `.rpm`, AppImage, `.tar.gz` |

אפליקציית ה־Mac חתומה ב־Developer ID שלנו ומאושרת על ידי Apple ([חדשות](/news/mac-signed-and-notarized)). קובצי Windows ו־Linux עדיין לא חתומים דיגיטלית, ולכן Windows SmartScreen מזהיר: לחצו **מידע נוסף** (More info) ואז **הפעל בכל זאת** (Run anyway). בדקו כל קובץ מול `SHA256SUMS`. הגרסה כוללת גם חבילה ל־Microsoft Store (`.msix`) לצורך ההגשה ל־Store; MyXterm עדיין לא ב־Store. sessions שמורים, הגדרות ורשומות ב־keychain עוברים מגרסאות התצוגה המקדימה הקודמות.

## מה נוסף מאז הפוסטים הקודמים שלנו

- **Workspaces:** שמרו לשוניות, פיצולים וכותרות בשם, ופתחו אותם שוב כלשוניות "קרות" שמתחברות רק כשמבקשים. אופציונלי: שחזור ה־session האחרון בעת ההפעלה, ופתיחה בבת אחת של תיקייה שלמה או של בחירה ([#70](https://github.com/adramelech/MyXterm/pull/70)).
- **RDP בלשונית:** מובנה כברירת מחדל, כך ש־Mac לא צריך אפליקציה של Microsoft ([#93](https://github.com/adramelech/MyXterm/pull/93)); שרתים בלי NLA כמו xrdp, ו־graphics pipeline של GNOME ([#28](https://github.com/adramelech/MyXterm/pull/28)); העתקה והדבקה של טקסט וקבצים ([#74](https://github.com/adramelech/MyXterm/pull/74)).
- **Copy on select** והדבקה בלחצן עכבר, שניהם כבויים כברירת מחדל ([#95](https://github.com/adramelech/MyXterm/pull/95)).
- **דוחות קריסה** שנשארים במחשב שלכם, והודעה בהפעלה הבאה. שום דבר לא נשלח לשום מקום ([#83](https://github.com/adramelech/MyXterm/pull/83)).
- **הודעות עדכון חתומות:** מפתחות החתימה של העדכונים מובנים, ומטא־דאטה העדכונים של RC1 חתומה, כך שאפשר להודיע ל־RC1 על הגרסה הבאה ([#94](https://github.com/adramelech/MyXterm/pull/94)).
- הסמל **Trail** ב־Dock, ב־Finder, בתפריט התחל ובמפעילים של Linux ([#96](https://github.com/adramelech/MyXterm/pull/96), [#108](https://github.com/adramelech/MyXterm/pull/108)).
- **מאחורי הקלעים:** מודל איומים לכל האפליקציה ([#92](https://github.com/adramelech/MyXterm/pull/92)), ו־fuzzing של ה־parsers של המסוף ושל ZMODEM בכל הרצת CI, שמצא באג אחד בשמות קבצים ([#85](https://github.com/adramelech/MyXterm/pull/85), [#91](https://github.com/adramelech/MyXterm/pull/91)).

## תוקן

- **בקרת זרימה ב־SSH.** המנוע המובנה סגר ערוץ כששרת מהיר הקדים לשונית עמוסה. עכשיו השרת ממתין ([#80](https://github.com/adramelech/MyXterm/pull/80)). בדיקות passphrase כבר לא תוקעות לשוניות אחרות ([#75](https://github.com/adramelech/MyXterm/pull/75)).
- **קבצים שמורים שורדים קריסה באמצע שמירה**, וקובץ הגדרות פגום נשמר בצד ולא אובד ([#73](https://github.com/adramelech/MyXterm/pull/73)).
- שמירת פרטי הזדהות עלולה הייתה להקפיא את החלון ב־macOS ([#99](https://github.com/adramelech/MyXterm/pull/99)).
- אפשר להשתמש בדיאלוגים של PROD במלואם מהמקלדת ([#104](https://github.com/adramelech/MyXterm/pull/104)).
- החבילות הניידות ל־Linux קרסו בעת ההפעלה ([#107](https://github.com/adramelech/MyXterm/pull/107)).
- שני sessions של RDP ל־host אחד בפורטים שונים נפתחים כעת בלשוניות נפרדות ([#100](https://github.com/adramelech/MyXterm/pull/100)).

## בעיות ידועות ב־RC1

תוויות סביבה מותאמות אישית, שינוי או מחיקה של סיסמה שמורה, ותיקונים להגנת ההדבקה ב־PROD, לשינוי גודל ב־RDP, לקבצים גדולים דרך לוח ההעתקה של RDP ולשמות משתמש ב־RDP עם רווחים נכנסו אחרי RC1. הם נמצאים ב־builds האחרונים של גרסת התצוגה המקדימה, ויהיו ב־RC2. ה[פוסט הבא](/news/since-rc1-labels-and-password-changes) מפרט אותם.

## עדיין לא נבדק

- קובצי RC1 ב־Windows וב־Linux ידנית: בינתיים CI מתקין ומפעיל אותם; הבדיקה הידנית נעשתה על ה־build שקדם ל־RC1.
- פקודת `brew install` על Mac נקי.
- הודעת עדכון מ־RC1 לגרסה חדשה יותר: היא דורשת את RC2.

מצאתם בעיה? ספרו לנו ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
