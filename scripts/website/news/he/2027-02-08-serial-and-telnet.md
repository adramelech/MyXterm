---
title: קונסולות טוריות ו־Telnet לציוד רשת
slug: serial-and-telnet
publish: 2027-02-08
summary: sessions טוריים עם גילוי פורטים, פריסטים של יצרנים ו־Send BREAK, ולקוח Telnet שפס הזהות שלו תמיד אומר שהחיבור אינו מוצפן.
source: 1bc9142df50c
---

לא הכול מדבר SSH. קונסולות out-of-band, סוויצ'ים שהרגע הוצאו מהקופסה וציוד מעבדה עדיין צריכים כבל טורי או Telnet. שני סוגי ה־session נכנסו ל־MyXterm ב־27 בנובמבר 2026 ([0f97796](https://github.com/adramelech/MyXterm/commit/0f97796)).

## Serial

צרו session, בחרו באריח Serial, והעורך יציג את הפורטים שנמצאו. במתאמי USB הוא מציג את מזהי היצרן והמוצר ואת שם המוצר. Refresh מחפש שוב. ב־macOS מוצגים רק ההתקנים `/dev/cu.*`, שהם אלה שרוצים לחיבורים יוצאים.

הגדרות הקו:

- baud rate מ־9600 עד 115200, או ערך מותאם אישית;
- data bits, parity ו־stop bits;
- בקרת זרימה: ללא, RTS/CTS או XON/XOFF.

יש פריסטים לקונסולות של Cisco, Juniper, Arista ו־FortiGate (‏9600 8N1), כל אחד עם קישור לתיעוד של היצרן, ואורך BREAK (‏250 ms כברירת מחדל). Send BREAK נמצא בפס הזהות ובקיצור ⌘⌥B (‏Ctrl+Shift+Alt+B ב־Windows וב־Linux), לרגעים שבהם צריך ROMMON או boot loader.

שגיאות מסתיימות במצב DISCONNECTED ברור במקום בתקיעה: הפורט תפוס, אין לכם הרשאה (ב־Linux ההודעה מפנה לקבוצה `dialout`), או שהמתאם נותק. ב־Unix הקורא ממתין ב־`poll(2)` בלי טיימר, כך שקונסולה סרק לא מעירה את ה־CPU לפי לוח זמנים.

## Telnet

sessions של Telnet מקבלים host ופורט (‏23 כברירת מחדל) ומנהלים משא ומתן על האפשרויות הרגילות: suppress go-ahead, echo, terminal type, window size ו־binary. המנוע כתוב כך שהמשא ומתן לא יכול להיכנס ללולאה. פס הזהות אומר TELNET · unencrypted בכל חלונית Telnet, וה־tooltip בעץ אומר "Telnet · not encrypted" במילים.

שני הסוגים רצים על אותו מנוע מסוף כמו כל השאר ([Session::spawn_stream](https://github.com/adramelech/MyXterm/commit/0f97796)): thread קורא עם buffer קבוע אחד, תור כתיבה חסום וחיבור מחוץ ל־thread של ה־UI. כשהקו נופל הם מקבלים את סרגל החיבור מחדש בתוך החלונית ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5)), ורישום ה־session עובד גם עליהם.

## נבדק מול מה?

הקוד הטורי נבדק על זוג pseudo-terminal: קלט ופלט, סגירה, ניתוק ו־BREAK. הוא **לא** אומת עדיין על חומרת USB אמיתית, וגם לא קריאה חוזרת של הגדרות הקו, קבלת BREAK או הרצה ב־Windows וב־Linux. ב־Windows הקורא גם מתעורר כל 500 ms במקום להמתין בלי טיימר.

לקוח ה־Telnet נבדק מול שישה שירותי Telnet ציבוריים ב־28 בנובמבר, ונמצא ותוקן באג אחד במשא ומתן. זה מקבל פוסט משלו בהמשך. כל זה הוא המצב ב־28 בנובמבר 2026, לפני כל ניסיון עם התקני Cisco או Juniper אמיתיים או עם console servers; המצב הנוכחי נמצא ב[דף היכולות](/features). סטטוס: SER-001 ו־PROTO-001 ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
