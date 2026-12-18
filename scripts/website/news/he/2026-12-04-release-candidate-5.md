---
title: MyXterm 0.1.0-rc.5: קיצורי Shift ב־Windows וב־Linux, פקודות שלמות ביומני session, ובדיקות עדכון שמוצאות את ה־RC הבאה
slug: release-candidate-5
publish: 2026-12-04
kind: announcement
summary: RC5 מתקנת קיצורי Shift ב־Windows וב־Linux, פקודות ארוכות ביומני טקסט רגיל ואת בדיקת העדכונים. RC1 עד RC4 לא יקבלו הודעה על RC5: הורידו אותה פעם אחת.
source: 45a379546f85
---

[MyXterm v0.1.0-rc.5](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.5) פורסמה ב־GitHub ב־4 בדצמבר 2026. היא מתקנת את מה שבדיקות של [RC4](/news/release-candidate-4) ב־Linux מצאו: קיצורי מקלדת, יומני session בטקסט רגיל ובדיקת העדכונים. זו עדיין גרסת pre-release; אין עדיין גרסה יציבה.

## ב־RC1 עד RC4? הורידו את RC5 פעם אחת ידנית

בהגדרות ברירת המחדל, RC1 עד RC4 לא מקבלות הודעה ש־RC5 קיימת: כל גרסאות MyXterm עד כה הן pre-release, והן מחפשות pre-releases רק כש־**Include preview builds** מופעל, והוא לא היה מופעל כברירת מחדל. הורידו את RC5 פעם אחת מ[דף ההורדה](/download), או פתחו **Help › Updates…**, הפעילו **Include preview builds** ולחצו **Check now**. מ־RC5 ואילך, release candidates מוצאות release candidates חדשות יותר כברירת מחדל.

## הורדה ובדיקה

ב[דף הגרסה](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.5): `.dmg` ו־`.zip` ל־Macs עם Apple silicon, `.msi` ו־`.zip` נייד ל־Windows x64, `.deb`, `.rpm`, AppImage ו־`.tar.gz` ל־Linux x64. אפליקציית ה־Mac חתומה ומאושרת על ידי Apple; קובצי Windows ו־Linux עדיין לא חתומים דיגיטלית, ולכן Windows SmartScreen מזהיר. בדקו כל קובץ מול `SHA256SUMS` ([איך](/articles/is-myxterm-safe-to-install)). ב־Mac, `brew install --cask adramelech/tap/myxterm@rc` מתקין גם את RC5.

## תוקן

### קיצורי Shift ב־Windows וב־Linux

**Ctrl+Shift+,** הקליד `<` ל־shell במקום לפתוח את Settings, ו־**Alt+Shift+=** ו־**Alt+Shift+-** לא פיצלו את החלונית. Windows ו־Linux מדווחות על Shift עם מקש פיסוק כתו המוזז בלי Shift, ולכן הקיצורים האלה מעולם לא תאמו. עכשיו הם תואמים גם את הצורה הזו, וה־shell כבר לא מקבל את התו. macOS ללא שינוי ([#133](https://github.com/adramelech/MyXterm/pull/133)).

### פקודות ארוכות ביומני session בטקסט רגיל

פקודה רחבה מהחלונית נשמרה משובשת, וסופה נכתב על ה־prompt: היומן לא ידע מה רוחב החלונית. עכשיו היומן עוקב אחר הרוחב לאורך כל שינוי גודל ומשחזר עריכת שורה כפי שהמסך מציג אותה: פקודה שנשברה לכמה שורות היא שורה אחת ביומן. נבדק עם הקלטות של sessions של bash ו־zsh ([#135](https://github.com/adramelech/MyXterm/pull/135)).

### בדיקת העדכונים

- release candidate מחפשת כעת release candidates חדשות יותר כברירת מחדל. גרסאות יציבות עדיין מקבלות רק גרסאות יציבות; הבחירה שלכם ומדיניות של מנהל מערכת עדיין גוברות.
- מבין הגרסאות החתומות נבחרת הגרסה הגבוהה ביותר, ולא הראשונה ש־GitHub מציג.
- ב־Linux, עותק `.tar.gz` במחשב שבו מותקן ה־`.deb` כבר לא נחשב בטעות להתקנת `.deb` ([#136](https://github.com/adramelech/MyXterm/pull/136)).

## שופר

- יומני טקסט רגיל במצב **New file** מקבלים כעת שורות כותרת עליונה ותחתונה שמציינות את ה־session, ה־host והשעה. **Settings › Logging › Header and footer lines** מופעל כברירת מחדל, גם בהגדרות קיימות. יומנים גולמיים (raw) ללא שינוי ([#135](https://github.com/adramelech/MyXterm/pull/135)).

## בעיות ידועות

- במקומות ש־Alt+Shift מחליף בהם את פריסת המקלדת, אי אפשר להקליד קיצורים עם Alt ו־Shift: המערכת תופסת אותם קודם. השתמשו בתפריט הלשונית, בתפריט **Pane** או בלוח הפקודות (BUG-048, פתוח).
- הצורות החדשות משתמשות בתווים של פריסת US; בפריסה גרמנית, למשל, Ctrl+Shift+, עדיין לא פותח את Settings.

## עדיין לא נבדק

- Windows 11 ידנית: מכונת המעבדה עדיין בהקמה. ב־Windows התיקונים האלה נבדקו רק ב־CI; תיקון העדכון נבדק חי ב־Linux.
- התקנת עדכון מתוך האפליקציה.
- פריסות מקלדת שאינן US, ו־Wayland: קיצורי Linux נבדקו תחת X11 עם מקשים מדומים.
- יומני session מ־session חי של SSH, ובדיקה ידנית חוזרת של התיקונים האלה ב־macOS.

מצאתם משהו? ספרו לנו ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
