---
title: מה ביקשתם מאז 0.1.2, ומה עשינו
slug: user-requests-after-0-1-2
publish: 2026-12-13
kind: announcement
summary: מאז 0.1.2 ביקשתם פונטים, טקסט חד יותר, zoom ו־VNC. הנה מה שכבר ב־main עבור 0.1.3, מה בעבודה, מה מתוכנן ומה לא נבדק.
source: 1c1e1c1ff400
---

[0.1.2](/news/myxterm-0-1-2-mouse-and-jump-hosts) יצא ב־12 בדצמבר. מאז המשכתם לכתוב ב־GitHub וב־Habr. תודה. כאן מפורט מצב כל בקשה ב־13 בדצמבר 2026. **0.1.3 עדיין לא פורסם.** כל מה שתחת "Added" נמצא רק ב־`main`.

## Added

- **פונט, גודל וצבעים במסוף** ([#225](https://github.com/adramelech/MyXterm/issues/225), חלק הפונטים של [#212](https://github.com/adramelech/MyXterm/issues/212), ‏[PR #276](https://github.com/adramelech/MyXterm/pull/276)). ב־Settings > Terminal יש בורר פונטים, גודל פונט ברירת מחדל וערכת צבעים שכבר לא עוקבת אחרי ערכת הנושא של האפליקציה: Automatic, ‏Night, ‏Day, ‏Night HC, ושתיים חדשות, Slate ו־Sand.
- **Zoom עם Ctrl וגלגלת העכבר** ([#278](https://github.com/adramelech/MyXterm/issues/278), ‏[PR #283](https://github.com/adramelech/MyXterm/pull/283)), בכל מערכת הפעלה.
- **בדיקות עדכון מופעלות כברירת מחדל** ([PR #274](https://github.com/adramelech/MyXterm/pull/274)). המטא־דאטה חתומה, שום דבר לא מזהה אתכם, ואפשר לכבות. עדכון אף פעם לא מפעיל מחדש את האפליקציה מעל sessions חיים.
- **VNC בלשונית של MyXterm, גם דרך tunnel של SSH** ([PR #268](https://github.com/adramelech/MyXterm/pull/268)). לוח העתקה וסיסמה שמורה ל־VNC עוד יגיעו.

## Fixed

- **טקסט חד יותר ב־Windows** ([#277](https://github.com/adramelech/MyXterm/issues/277), ‏[PR #283](https://github.com/adramelech/MyXterm/pull/283)). כשהחלקת הפונטים כבויה, הטקסט היה רך. עכשיו הוא מצויר בלי טשטוש, ותאי המסוף יושבים על פיקסלים שלמים בכל מערכת הפעלה. גם זה רק ב־`main`.

## In progress

התיקונים כתובים; ה־pull requests פתוחים ובבדיקה.

- אי אפשר היה להזיז את החלון כשסרגל הפקודות מוסתר ([PR #284](https://github.com/adramelech/MyXterm/pull/284), דווח ב־Habr).
- ב־Windows 10 1809 אי אפשר היה לגרור את החלון והוא איבד פוקוס ([#287](https://github.com/adramelech/MyXterm/issues/287), ‏[PR #290](https://github.com/adramelech/MyXterm/pull/290)).
- בחירת טקסט ארוך ממסך אחד, ו־Shift+קליק להרחבת הבחירה ([#275](https://github.com/adramelech/MyXterm/issues/275), ‏[PR #291](https://github.com/adramelech/MyXterm/pull/291)).
- שמות משתמש SSH עם סימן שטרודל, כמו `a@b.com` ([#261](https://github.com/adramelech/MyXterm/issues/261)).
- תצוגת הרשימה או הרשת של Files נשמרת, וה־SFTP panel מפסיק להיפתח מחדש בכל פעם ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- הגדרה שמאפשרת ל־Ctrl+PgUp ול־Ctrl+PgDn להגיע ל־vim במקום להחליף לשוניות ([#201](https://github.com/adramelech/MyXterm/issues/201)).

## Planned

עדיין בלי תאריכים. ראו את [מפת הדרכים](/roadmap).

- שלבי כניסה אחרי התחברות SSH: להפוך ל־root עם `su -` או `sudo -i`, כשהסיסמה מגיעה ממאגר הסיסמאות של מערכת ההפעלה ולעולם לא מקובץ ה־sessions ([#292](https://github.com/adramelech/MyXterm/issues/292)).
- RDP keep-alive, כדי שהמכונה המרוחקת לא תינעל בחוסר פעילות ([#288](https://github.com/adramelech/MyXterm/issues/288)).
- עריכת קובץ מרוחק מפאנל Files בעורך חיצוני ([#270](https://github.com/adramelech/MyXterm/issues/270)).
- פתיחת חיבור בלשונית חדשה בקליק אמצעי ([#259](https://github.com/adramelech/MyXterm/issues/259)).
- פלטת ANSI ([#238](https://github.com/adramelech/MyXterm/issues/238)).
- סדר ידני של sessions ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- אפשרות לדלג על אישור הסגירה ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- הצגת הטקסט שבלוח ההעתקה לפני הדבקה של כמה שורות ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- גרירת לשונית אל הלשונית הנוכחית כדי לראות את שתיהן זו לצד זו, כמו ב־Termius ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- רישום כל הפקודות ביומן ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- שינוי מלא של קיצורי המקלדת ב־Settings ([#201](https://github.com/adramelech/MyXterm/issues/201)).

אפליקציות מובייל ל־iOS ול־Android יגיעו אחרי שאפליקציית שולחן העבודה תהיה יציבה ושלמה.

## Waiting for you

שלושה תיקונים של 0.1.2 צריכים מילה ממי שדיווחו עליהם: התחברות ב־SSH עם סיסמה ([#208](https://github.com/adramelech/MyXterm/issues/208)), קפיאות של פורט COM ([#217](https://github.com/adramelech/MyXterm/issues/217)) והחלון במסכים קטנים ([#221](https://github.com/adramelech/MyXterm/issues/221)). האם 0.1.2 עובד אצלכם עכשיו? תגובה קצרה ב־issue מספיקה.

## Not tested yet

רוב הפריטים של 0.1.3 מכוסים בבדיקות אוטומטיות בלבד. אנחנו בודקים ידנית ב־Windows וב־Linux לפני הגרסה. עד אז, התייחסו אליהם כאל לא נבדקים.

## Tell us

משהו שגוי או חסר? [פתחו issue](https://github.com/adramelech/MyXterm/issues) או התחילו [דיון ב־GitHub](https://github.com/adramelech/MyXterm/discussions). בדרך כלל אנחנו מתקנים תוך שעות עד ימים.
