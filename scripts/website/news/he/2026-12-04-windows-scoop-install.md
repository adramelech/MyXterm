---
title: התקנת MyXterm ב־Windows עם Scoop
slug: windows-scoop-install
publish: 2026-12-04
kind: announcement
summary: ל־MyXterm יש bucket משלו ב־Scoop: שתי פקודות מתקינות ב־Windows את ה־release candidate, ההורדה נבדקת, והנתונים שלכם שורדים עדכונים.
source: e53cd93dee50
---

מאז 4 בדצמבר 2026 יש ל־MyXterm bucket משלו ב־[Scoop](https://scoop.sh/), [adramelech/scoop-bucket](https://github.com/adramelech/scoop-bucket). אם אתם כבר משתמשים ב־Scoop ב־Windows, שתי פקודות ב־PowerShell מתקינות את ה־release candidate הנוכחי:

```
scoop bucket add myxterm https://github.com/adramelech/scoop-bucket
scoop install myxterm/myxterm-rc
```

## נוסף

- **החבילה `myxterm-rc`.** זהו קובץ ה־`.zip` הנייד מ־[GitHub Releases](https://github.com/adramelech/MyXterm/releases), ש־Scoop פותח, עם קיצור דרך בתפריט Start. אין צורך בהרשאות מנהל. ה־release candidates עדיין לא חתומים דיגיטלית.
- **הורדה מאומתת.** Scoop משווה את הקובץ ל־SHA-256 שפורסם עם הגרסה, ודוחה אותו אם הם שונים.
- **נתונים ששורדים עדכונים.** ההגדרות, ה־sessions, היומנים וה־hosts המהימנים של SSH נמצאים בתיקיית ה־persist של Scoop, `~\scoop\persist\myxterm-rc\data`, ולכן הם נשארים לאורך עדכונים והתקנות מחדש. הפקודה `scoop uninstall --purge myxterm-rc` מסירה גם אותם. הסיסמאות השמורות נמצאות, כרגיל, ב־Windows Credential Manager.
- **גרסאות חדשות ללא מגע יד.** ה־bucket בודק את GitHub Releases כל ארבע שעות ומאמץ release candidate חדש בלי שמישהו יתערב.
- **MyXterm יודע שהותקן מ־Scoop.** החל מה־release candidate הבא, עותק שהותקן כך כבר לא מחליף את הקבצים של עצמו כשבדיקת העדכונים מוצאת גרסה חדשה. בדף Updates מוצגת במקום זה הפקודה: `scoop update myxterm-rc`. כך הגרסה ש־Scoop רושם אצלו נשארת נכונה. עד אז, ב־0.1.0-rc.5, עדכנו בפקודה הזו ולא מתוך האפליקציה.

הפרטים נמצאים ב[דף ההורדה ל־Windows](/download-windows) וב־[Where MyXterm keeps your data](https://github.com/adramelech/MyXterm/blob/main/docs/user/DATA_LOCATIONS.md).

## תוקן

אין תיקונים בפוסט הזה.

## עדיין לא נבדק

- ההתקנה עוברת על runner מסוג `windows-latest` ב־GitHub Actions, ב־[בדיקות](https://github.com/adramelech/scoop-bucket/actions) של ה־bucket עצמו. עדיין אף אחד לא ניסה אותה ידנית על מחשב Windows 10 או 11.
- הדרך שבה MyXterm מזהה התקנת Scoop מכוסה בבדיקות אוטומטיות של מבנה התיקיות, ועדיין לא בהרצה בתוך התקנת Scoop אמיתית.

אם ניסיתם, ספרו לנו איך הלך ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
