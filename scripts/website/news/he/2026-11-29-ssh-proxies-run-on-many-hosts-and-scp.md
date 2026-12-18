---
title: SSH proxies, פקודה אחת על הרבה hosts, ו־SCP להתקני רשת
slug: ssh-proxies-run-on-many-hosts-and-scp
publish: 2026-11-29
kind: announcement
summary: SSH דרך SOCKS5, HTTP ופקודות proxy, פקודה אחת על הרבה hosts עם canary קודם, ו־SCP להתקנים בלי SFTP. הכול גרסאות ראשונות לתצוגה מקדימה.
source: c0b711fb87a6
---

כל מה שלהלן מוזג ל־main branch ייכנס לגרסת התצוגה המקדימה הבאה, אלא אם צוין אחרת. יכולות חדשות הן פרוסות ראשונות ומסומנות כחלקיות.

## נוסף

### SSH דרך proxy

session שמור של SSH יכול לעבור דרך proxy מסוג SOCKS5, דרך HTTP CONNECT proxy או דרך פקודת proxy, למשל מנהל sessions של ענן (`aws ssm start-session --target %h`). מגדירים זאת ב־**Network → Proxy** בעורך ה־sessions ([#38](https://github.com/adramelech/MyXterm/pull/38)).

- זה עובד גם לפני jump hosts.
- פקודת proxy היא רשימת ארגומנטים, אף פעם לא שורת shell.
- סיסמת proxy מגיעה רק מפרטי הזדהות בשם מסוג סיסמה, שרשימת ה־hosts שלהם כוללת את ה־proxy, ודורשת את מנוע ה־SSH המובנה.
- session עם הגדרות proxy לא תקינות לא נפתח; הוא אף פעם לא חוזר לחיבור ישיר.
- עם מנוע OpenSSH של המערכת, פקודות proxy נדחות כרגע ב־Windows.

### הרצת פקודה אחת על הרבה hosts

**Tools → Run command on hosts…** לוקח את ה־hosts שנבחרו בסרגל הצד ([#40](https://github.com/adramelech/MyXterm/pull/40)).

- **Preview** מציג כל host עם הסביבה שלו, הכתובת, שרשרת ה־jump ואופן ההתחברות.
- host של canary רץ ראשון; אתם קוראים את התוצאה שלו ואז לוחצים Continue.
- hosts של PROD, ו־hosts בלי סביבה, דורשים כל אחד סימון משלו ומקבלים canary משלהם.
- רשומת audit נכתבת לפני שנשלח משהו.
- התוצאות מקובצות לפי פלט זהה וניתנות לייצוא כ־TSV או JSON.

רק במנוע המובנה; עדיין אין פקודות מרובות שורות.

### SCP כשבהתקן אין SFTP

ראוטרים, סוויצ'ים ואפליקציות ייעודיות (appliances) מסרבים לעיתים קרובות ל־SFTP. חלונית Files עוברת עכשיו ל**מצב SCP**: מקלידים נתיב ואז **Download** או **Upload files…**, דרך החיבור של המסוף עצמו ([#41](https://github.com/adramelech/MyXterm/pull/41)).

- כשה־checksums פעילים, שני הכיוונים נבדקים עם SHA-256.
- החלפת קובץ קיים מצריכה אישור: SCP לא יכול לכתוב לשם זמני.
- קבצים בודדים בלבד; עדיין אין תיקיות.

### תוספות קטנות

- tmux, vim ו־neovim יכולים להעתיק ללוח ההעתקה שלכם (OSC 52), רק מיד אחרי שהקלדתם באותה חלונית ועד 1 MB. ⌘-click (Ctrl-click ב־Windows וב־Linux) פותח כתובות אינטרנט ([#34](https://github.com/adramelech/MyXterm/pull/34)).
- מנוע ה־SSH המובנה מציע קודם החלפת מפתחות פוסט־קוונטית ML-KEM ([#37](https://github.com/adramelech/MyXterm/pull/37)).
- באתר יש עמוד [roadmap](/roadmap) ([#42](https://github.com/adramelech/MyXterm/pull/42)).

## תוקן

- תיבת Connect מקבלת כתובות `rdp://` ו־`vnc://`; סגירת לשונית עם RDP פעיל מציינת את שם ה־session במקום "0 live sessions" ([#32](https://github.com/adramelech/MyXterm/pull/32)).
- התיקון לטקסט הלבן הבלתי נראה בערכת הנושא High contrast מוזג ([#30](https://github.com/adramelech/MyXterm/pull/30)).
- עדכון ספרייה בעקבות advisory אבטחה ב־curve25519-dalek; ה־builds שלנו לא השתמשו בקוד שנפגע ([#36](https://github.com/adramelech/MyXterm/pull/36)).
- עמוד ה[פרטיות](/privacy) מציין עכשיו את Cloudflare Web Analytics, שאינו קובע cookies ([#35](https://github.com/adramelech/MyXterm/pull/35), [#39](https://github.com/adramelech/MyXterm/pull/39)).
- **תצוגה מקדימה של העתקה והדבקה ב־RDP (עדיין בסקירה, לא מוזג):** העתקת כמה קבצים ב־session המרוחק הכניסה ללוח ההעתקה של ה־Mac רק את הראשון, כך ש־Finder הדביק קובץ אחד. עכשיו כל הקבצים נכנסים ללוח ההעתקה, וכתיבה חלקית מדווחת כשגיאה. התגלה בבדיקה חיה מול Windows Server 2022 ([a0cfb84](https://github.com/adramelech/MyXterm/commit/a0cfb84)).

## עוד לא נבדק

הרצות הבדיקה של macOS ו־Windows ב־GitHub מדולגות בינתיים; השינויים האלה עברו רק את ההרצה ב־Linux. Proxies, SCP ו־Run on hosts לא נוסו ידנית ב־Windows או ב־Linux, והמסכים החדשים שלהם לא נבדקו באפליקציה הרצה. SCP עדיין לא פגש התקן רשת אמיתי, ו־SCP דרך מנוע OpenSSH של המערכת לא נבדק מקצה לקצה.

ניסיתם? ספרו לנו מה עבד ב־[issue](https://github.com/adramelech/MyXterm/issues).
