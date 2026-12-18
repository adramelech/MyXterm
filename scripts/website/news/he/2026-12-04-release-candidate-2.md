---
title: MyXterm 0.1.0-rc.2: תוויות סביבה משלכם ושינוי סיסמאות
slug: release-candidate-2
publish: 2026-12-04
kind: announcement
summary: RC2 מוסיפה תוויות סביבה מותאמות אישית, Change ו־Forget לסיסמאות שמורות, הגנת הדבקה מחמירה יותר ב־PROD ותיקוני RDP. חתומה ומאושרת ב־macOS.
source: 83979e32926c
---

[MyXterm v0.1.0-rc.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) פורסמה ב־GitHub ב־4 בדצמבר 2026, כמה שניות לפני RC3. היא RC1 ([חדשות](/news/release-candidate-1)) ועוד כל מה שמוזג ב־3 בדצמבר, שהפוסט [מאז RC1](/news/since-rc1-labels-and-password-changes) מתאר בפירוט. זו עדיין גרסת pre-release: אין עדיין גרסה יציבה. אם אתם מתקינים היום, קחו את [RC3](/news/release-candidate-3), שמתקנת את הבעיות הידועות שלהלן.

## הורדה ובדיקה

ב[דף הגרסה](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.2) יש `.dmg` ו־`.zip` ל־Macs עם Apple silicon, `.msi` ו־`.zip` נייד ל־Windows x64, ו־`.deb`, `.rpm`, AppImage ו־`.tar.gz` ל־Linux x64. אפליקציית ה־Mac חתומה ב־Developer ID שלנו ומאושרת על ידי Apple. קובצי Windows ו־Linux עדיין לא חתומים דיגיטלית, ולכן Windows SmartScreen מזהיר לפני ההפעלה הראשונה. בדקו כל קובץ מול `SHA256SUMS`, למשל באמצעות `shasum -a 256 -c SHA256SUMS --ignore-missing`; [איך בודקים הורדה](/articles/is-myxterm-safe-to-install).

## נוסף

### תוויות סביבה משלכם

צוותים נותנים שמות שונים לסביבות שלהם: DEV, QA, UAT, שם של לקוח. **Settings → Hosts → Environment labels** מקבל כעת תוויות משלכם, כל אחת עם צבע ומתג **production-like**. תווית production-like מקבלת את כל אמצעי ההגנה של PROD: הגנת ההדבקה, ללא חיבור מחדש אוטומטי ופס ה־PROD, כך שהרשת החיה של לקוח מוגנת כמו ה־production שלכם ([#105](https://github.com/adramelech/MyXterm/pull/105)). איך עובד סימון PROD מוסבר ב[מודל האבטחה](/docs/security).

### Change ו־Forget לסיסמה שמורה

סיסמאות מתחלפות. **Change password…** ו־**Forget password** בעורך ה־session מעדכנים או מסירים את הסיסמה ב־keychain של מערכת ההפעלה בלי למחוק את ה־session ([#101](https://github.com/adramelech/MyXterm/pull/101)).

### Option as Meta ו־Alt as Meta

לתנועה בין מילים ב־Emacs וב־shell: מקש Option השמאלי, הימני או שניהם ב־macOS, Alt ב־Windows וב־Linux; כבוי כברירת מחדל ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## תוקן

- **הגנת ההדבקה ב־PROD:** פקודה אחת שמסתיימת בירידת שורה הורצה מיד ב־PROD. עכשיו כל הדבקה עם ירידת שורה שואלת קודם ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **Remember this password** עובד אחרי שגיאת הקלדה ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **RDP:** אין שולחן עבודה שחור אחרי שינוי גודל ([#97](https://github.com/adramelech/MyXterm/pull/97)), קבצים גדולים בלוח ההעתקה מגיעים עם התקדמות ([#103](https://github.com/adramelech/MyXterm/pull/103)), ושמות משתמש עם רווחים עובדים ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** מגיע לתוכנית שרצה במסוף ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## שופר

- **Cmd-click** על כתובת אינטרנט רגילה שואל לפני הפתיחה; **Enter** פותח את ה־host היחיד שנשאר בסינון, אלא אם הוא PROD; **Move Tab Left** ו־**Right** בתפריט Window של macOS ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- חלון About מציג את הסמל החדש ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## בעיות ידועות, תוקנו ב־RC3

- סגירת לשונית של shell מקומי עלולה הייתה לדלג על השאלה בזמן שתוכנית רצה, בחלק מה־shells ([#122](https://github.com/adramelech/MyXterm/pull/122)).
- ב־PROD, לחיצה אחת על Reconnect חיברה שוב אחרי ניתוק החיבור ([#124](https://github.com/adramelech/MyXterm/pull/124)).
- ב־session חדש, Tab דילג על שדות שם המשתמש והפורט ([#128](https://github.com/adramelech/MyXterm/pull/128)).

## עדיין לא נבדק

- RC1 ו־RC2 נבדקו ידנית ב־macOS; הבדיקות האלה מצאו את הבעיות שלמעלה. ב־Windows, CI מתקין ומפעיל את הקבצים; איש לא בדק את RC2 שם ידנית.
- חבילות Linux של RC2 ידנית על שולחן עבודה.
- קבצים גדולים בלוח ההעתקה של RDP מול שרת Windows.
- הודעת עדכון מ־RC1 ל־RC2.

שאלות או בעיות? ספרו לנו ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
