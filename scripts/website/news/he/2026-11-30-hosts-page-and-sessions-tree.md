---
title: הדף Hosts ועץ ה־sessions
slug: hosts-page-and-sessions-tree
publish: 2026-11-30
summary: המקום שבו נוחתים ב־MyXterm: דף Hosts עם כרטיסים ותצוגת רשימה, ועץ sessions עם תיקיות, אייקונים לפי סוג, גרירה ושחרור, וביטול פעולה.
image: assets/shots1120/hosts-dark.png
image_alt: חלון Hosts כהה עם סרגל הצד Sessions וכרטיסים המסומנים PROD, STG ו־LAB.
image_caption: הדף Hosts וסרגל הצד Sessions בערכת הנושא הכהה. נתוני הדגמה סינתטיים.
source: f0871b475c7b
---

> עדכון, 5 בדצמבר 2026: MyXterm כבר לא pre-alpha. כעת זו גרסת release candidate 0.1.0-rc.5, ועדיין אין גרסה יציבה. ראו את [הערות הגרסה](/docs/changelog).

MyXterm הוא תחנת עבודה חינמית בקוד פתוח (Apache-2.0) לאנשים שמבלים את היום במסופים: shells מקומיים, SSH, העברת קבצים, tunnels וקונסולות טוריות בחלון אחד, עבור macOS, Windows ו־Linux. הוא כתוב ב־Rust על ערכת GPUI, והוא pre-alpha. הוא מפותח ורץ ב־macOS, ה־builds של Windows ו־Linux יוצאים מ־CI, ועדיין אין גרסה חתומה. הפוסטים השבועיים האלה עוברים על חלק אחד באפליקציה בכל פעם, עם קישורים ל־commits שמאחוריו.

הראשון עוסק במקום שבו נוחתים: רשימת המכונות שמתחברים אליהן.

## הדף Hosts

הלשונית Hosts מוצמדת כלשונית הראשונה. היא נחתה ב־27 בנובמבר 2026 ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)) ועוצבה מחדש ב־28 בנובמבר ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)). כל session שמור הוא כרטיס קומפקטי עם השם שלו, הכתובת ושרשרת ה־hops (`bastion01 › ops@192.0.2.30`), וסימן סביבה אחד. הכרטיסים מקובצים לפי תיקייה, וכותרת כל קבוצה מסכמת מה יש בה, production קודם.

כלל אחד חשוב יותר ממה שנראה: לחיצה אחת רק בוחרת כרטיס, ולחיצה כפולה או Enter מתחברים. לחיצה מקרית לא יכולה לפתוח session של production. מעל 200 hosts הדף עובר כברירת מחדל לתצוגת רשימה וירטואלית, עם מתג Cards / List ([17d62a0](https://github.com/adramelech/MyXterm/commit/17d62a0)).

## עץ ה־sessions

סרגל הצד מציג את אותו מלאי כעץ. ב־28 בנובמבר הוא עבר לאינדקס במטמון ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)). האינדקס נבנה מחדש רק כשה־store, המסנן או קבוצת התיקיות המכווצות משתנים, והעץ מצויר כרשימה וירטואלית של שורות בגובה 28 px. במלאי סינתטי של 10,000 sessions ב־867 תיקיות, בניית האינדקס לקחה בערך 5 ms, והקשה אחת במסנן בערך 0.09 ms בחציון, ב־Mac של הפיתוח ([הערות benchmark](https://github.com/adramelech/MyXterm/blob/main/benchmarks/results/2026-11-28-session-tree-index/README.md)). זמן ה־frame באפליקציה הרצה עדיין לא נמדד, ולכן החלק הזה עדיין יעד.

באותו יום הגיעה גם העבודה על התיקיות:

- **תיקיות אמיתיות.** תיקיות ריקות קיימות בפני עצמן. כל יצירה, שינוי שם, העברה, פירוק קבוצה או מחיקה היא כתיבה אחת לקובץ ה־sessions, עם הודעת Undo ([bb29d69](https://github.com/adramelech/MyXterm/commit/bb29d69), [9453a82](https://github.com/adramelech/MyXterm/commit/9453a82)).
- **מחיקה זהירה.** מחיקת תיקייה פותחת חלון שסופר את ה־sessions, תתי־התיקיות, ה־sessions של PROD והלשוניות הפתוחות שלה. הוא מציין שפרטי ההזדהות לא נמחקים, ו־Cancel הוא ברירת המחדל.
- **גרירה ושחרור** של session, תיקייה או בחירה מרובה (Cmd/Ctrl-click, Shift-click), וגם "Move to…", גזירה והדבקה, פתיחה אוטומטית בריחוף ו־Escape לביטול ([573219b](https://github.com/adramelech/MyXterm/commit/573219b)). שחרור תיקייה לתוך עצמה נדחה. "Lock the session tree" בהגדרות עוצר את כל ההעברות.
- **אייקון אחד לכל סוג חיבור.** ל־SSH, mosh, Telnet, shell מקומי, פורט טורי, RDP, VNC, SFTP ו־FTP יש לכל אחד סמל משלו, וה־tooltip אומר במילים "Telnet · not encrypted" ([964923b](https://github.com/adramelech/MyXterm/commit/964923b)).

העץ עובד במלואו מהמקלדת. מקשי החצים מזיזים, חץ שמאלה וימינה מכווצים ומרחיבים, Enter פותח, Shift+F10 פותח את תפריט השורה, וההקלדה חוזרת למסנן.

## מה עוד לא נעשה

נכון ל־28 בנובמבר 2026, תיקיות לא מעבירות הגדרות ברירת מחדל ל־sessions שלהן. גם לערכת האייקונים עדיין לא נעשתה בדיקת רינדור בכל גודל ובכל ערכת נושא. שני הנושאים נמצאים במעקב ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SESS-002).
