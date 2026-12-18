---
title: SSH tunnels שמנקים אחרי עצמם
slug: ssh-tunnels
publish: 2027-02-01
summary: הפניות local, remote ו־SOCKS שמורות עם מצב חי, loopback כברירת מחדל, בלי host נושא שנבחר מראש, ובלי תהליכי ssh יתומים אחרי קריסה.
source: aee7f01e4189
---

Tunnels הם היכולת שמגדירים פעם אחת ושוכחים, עד שפתאום פורט תפוס או ש־`ssh -N` ישן עדיין רץ מהשבוע שעבר. מנהל ה־tunnels של MyXterm נכנס ב־27 בנובמבר 2026, קודם כמנוע ([387de43](https://github.com/adramelech/MyXterm/commit/387de43)) ואחר כך כלשונית ([d2030d9](https://github.com/adramelech/MyXterm/commit/d2030d9)).

## מה אפשר להגדיר

פתחו את הלשונית Tunnels מסרגל הפקודות או מלוח הפקודות. tunnel הוא הפניה שמורה, local‏ (`-L`), remote‏ (`-R`) או SOCKS דינמי (`-D`), דרך שרת SSH. את השרת בוחרים בחיפוש ב־sessions השמורים, שמראה את הסביבה של כל אחד מהם, או בהקלדת `user@host`. שום דבר לא נבחר מראש, כך ש־tunnel אף פעם לא רוכב בשקט על host של production ([737b696](https://github.com/adramelech/MyXterm/commit/737b696)). אפשר לשים tunnels בקבוצות.

כל tunnel מציג את מצבו החי: up, reconnecting, או failed עם הסיבה. ליעדי web יש כפתור "Open in browser". Tunnels ממשיכים לרוץ כשסוגרים את הלשונית, כי המריץ לא שייך ללשונית.

## ברירות מחדל שמגינות עליכם

- **Loopback כברירת מחדל.** קשירת listener ל־LAN דורשת הסכמה מפורשת ומדווחת כסיכון.
- **התנגשויות נמצאות לפני ההפעלה.** כתובות האזנה כפולות מסומנות, ופורט מקומי תפוס נכשל מיד עם הודעה ברורה כמו "port 8080 on 127.0.0.1 is already in use".
- **הפעלה אוטומטית אף פעם לא משתמשת ב־carrier של PROD.**
- **אין סודות בקובץ.** `tunnels.toml` לא מכיל סיסמאות ונכתב באופן אטומי, עם עותק גיבוי.

## איך זה רץ

המנוע מריץ את ה־`ssh -N` של המערכת עם ארגומנטים מובנים (אף פעם לא מחרוזת shell), עם `ExitOnForwardFailure`, `BatchMode` ו־keepalives. אם החיבור נופל, הוא מתחבר מחדש עם backoff חסום של 60 שניות לכל היותר. עצירת tunnel עוצרת את ssh יחד עם כל קבוצת התהליכים שלו. לכל tunnel יש גם control socket פרטי, כך שאם MyXterm עצמו קורס, אפשר עדיין למצוא ולסגור דרכו תהליכי ssh שנשארו.

הלשונית נבדקה מול VM במעבדה ב־27 בנובמבר: ההפניה עלתה, באנר ה־SSH המרוחק נקרא דרכה, ואחרי Stop לא נשאר אף תהליך ssh.

## תיקונים משרת אמיתי

בדיקת מעבדה מול שרת אמיתי חשפה שלוש נקודות גסות, שתוקנו ב־28 בנובמבר ([f567c48](https://github.com/adramelech/MyXterm/commit/f567c48)). הקלדת `user@host` כ־carrier עובדת עכשיו בלי לחיצה נוספת. תוויות סוג ה־tunnel כבר לא גולשות מהטופס. והשגיאה על host key לא מהימן אומרת עכשיו מה לעשות בעניינה.

## מגבלות

נכון ל־28 בנובמבר 2026, tunnels מתחברים רק עם מפתחות או עם ה־agent. tunnel שצריך סיסמה עדיין לא נתמך. ב־Windows המריץ עובד בלי ה־control socket, ונתיב זה לא אומת על מכונה אמיתית. sessions של RDP ו־VNC כבר יכולים להשתמש במנוע הזה לאפשרות "via SSH" שלהם, ופוסט מאוחר יותר יעסוק בכך. העיצוב מתועד ב־[ADR-0005](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0005-tunnels-openssh-runner.md), והסטטוס הוא TUN-001 ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
