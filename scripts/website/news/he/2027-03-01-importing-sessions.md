---
title: מעבר עם ה־sessions שלכם מ־MobaXterm, PuTTY ו־SecureCRT
slug: importing-sessions
publish: 2027-03-01
summary: מייבאי ה־sessions של MobaXterm, PuTTY, SecureCRT ו־~/.ssh/config: מה הם קוראים, מה הם אף פעם לא קוראים, ומה עדיין לא מכוסה.
source: 6a28b11e1131
---

אף אחד לא עובר למסוף אחר אם זה אומר להקליד מחדש מאתיים hosts. ל־MyXterm יש מייבאים מימיו הראשונים. הפוסט הזה מסביר מה הם קוראים, וחשוב לא פחות, מה לא.

## ‏~/.ssh/config

מאז 27 בנובמבר 2026 סרגל הצד מציג את ה־hosts שב־`~/.ssh/config` בקבוצה משלהם ([9555bb6](https://github.com/adramelech/MyXterm/commit/9555bb6)). זו תצוגה לקריאה בלבד: MyXterm אף פעם לא כותב לקובץ הזה.

## MobaXterm

Import MobaXterm Sessions… בתפריטים, או Import בדף Hosts, קורא ייצוא `.mxtsessions` או קובץ `MobaXterm.ini`. המפרש נכנס ב־27 בנובמבר ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)) ופעולת הייבוא באותו יום ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)).

- הוא מביא sessions של SSH עם התיקיות ו־SSH gateways שלהם. הוא מבין את ה־escaping של MobaXterm ואת טקסט ה־code page הישן של Windows.
- הוא **אף פעם לא קורא סיסמאות**, גם כשהקובץ מכיל אותן.
- סוגי session אחרים מדולגים ונספרים, ובאנר אומר לכם כמה sessions נכנסו ומה הושאר בחוץ.
- ייבוא חוזר בטוח. ה־sessions מקבלים מזהים יציבים, כך שייבוא שני לא יוצר כפילויות.

## PuTTY ו־SecureCRT

שני המייבאים נכנסו ב־27 בנובמבר ([413e398](https://github.com/adramelech/MyXterm/commit/413e398)) וקיבלו פריטי תפריט באותו ערב (Import PuTTY Sessions… ו־Import SecureCRT Sessions…, וכן בורר מקור בדף Hosts, [c850b28](https://github.com/adramelech/MyXterm/commit/c850b28)).

- **PuTTY:** ייצואי `.reg` (‏UTF-16 או UTF-8, כולל קובצי REGEDIT4 ישנים) ותיקיית `~/.putty/sessions` ב־Linux. הוא קורא host, פורט, משתמש, קובץ מפתח, דחיסה, X11, agent forwarding, keepalive ופקודה מרוחקת. מוסכמת Folder/Name של PuTTY הופכת לתיקיות. הגדרות proxy ונתיבי `.ppk` או נתיבי מפתחות של Windows מדווחים, כדי שתדעו מה לתקן ידנית.
- **SecureCRT:** ייצואי XML ועץ `Config/Sessions/*.ini`. סיסמאות שמורות נספרות ומדווחות, אך אף פעם לא מפוענחות או נשמרות. קורא ה־XML דוחה הצהרות DOCTYPE ולא מרחיב entities, כך שייצוא עוין לא יכול להשתמש בטריקים הקלאסיים של XML.

לכל מפרש יש מגבלות על גודל קובץ, אורך שורה, אורך שדה ומספר sessions. הבדיקות כוללות קלט קטוע וקלט זבל, ורק מפרשי PuTTY ו־SecureCRT הגיעו עם 23 בדיקות חדשות.

## פרטי ההזדהות נשארים אצלכם

אף מייבא לא מעביר סודות. אחרי ייבוא מוסיפים את הסיסמאות הדרושות כפרטי הזדהות בעלי שם, שנשמרים רק במאגר הסיסמאות של מערכת ההפעלה. פוסט קודם מסביר איך הם עובדים.

## מה עוד לא נעשה

נכון ל־28 בנובמבר 2026:

- מייבאי PuTTY ו־SecureCRT עדיין לא נבדקו מול ייצואים מהתוכנות האמיתיות.
- קריאת sessions של PuTTY ישירות מה־registry של Windows, ותצוגה מקדימה של dry-run לפני הייבוא, לא קיימות.
- sessions שאינם SSH (‏RDP, VNC, Telnet, serial) לא מיובאים מאף אחד מהכלים האלה.
- **Royal TS מתוכנן, לא התחיל.** השוואה כתובה בדקה מה ייבוא ידרוש. התוכנית היא להביא חיבורים ושמות של פרטי הזדהות, אף פעם לא סיסמאות ([ROYAL_TSX_GAP_2026-11-28.md](https://github.com/adramelech/MyXterm/blob/main/docs/research/ROYAL_TSX_GAP_2026-11-28.md)).

סטטוס: SESS-005, SESS-006 ו־SESS-008 ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
