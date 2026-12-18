---
title: MyXterm מוגשת ל־Microsoft Store, ו־RC5 פוגשת את Windows 11
slug: store-submission-and-windows-11
publish: 2026-12-04
kind: announcement
summary: MyXterm 0.1.0-rc.5 הוגשה ל־Microsoft Store וממתינה לסקירה. בדקנו את RC5 גם ידנית ב־Windows 11: מה עובד ומה אנחנו מתקנים.
source: debced16e6dc
---

ב־4 בדצמבר 2026 הגשנו את [MyXterm 0.1.0-rc.5](/news/release-candidate-5) ל־Microsoft Store. הסקירה (certification) של Microsoft אורכת בדרך כלל יום עד שלושה ימי עסקים; נפרסם שוב כשהדף יהיה חי. עד אז, משתמשי Windows יכולים להשתמש ב־`.msi` או ב־`.zip` הנייד מ[דף ההורדה](/download).

## למה גרסת Store

- **בלי אזהרת SmartScreen.** קובצי Windows שלנו עדיין לא חתומים דיגיטלית, ולכן Windows מזהירה לגבי ה־`.msi`; Microsoft חותמת על חבילות Store בעת האספקה.
- **עדכונים על ידי Windows.** Windows מתקינה ומעדכנת אותה כמו כל אפליקציית Store אחרת; בדיקת העדכונים של MyXterm עצמה כבויה שם. כמו כל build של MyXterm, היא חינמית ולא דורשת חשבון.
- **אותה אפליקציה.** נבנתה על ידי אותו CI מאותו commit כמו הגרסה ב־GitHub.

צילומי המסך של הדף מגיעים מה־build האמיתי ל־Windows, עם hosts בדויים וכתובות מהתיעוד:

![The Hosts page on Windows](/assets/news/store-windows/hosts.png)
![Two PowerShell panes side by side](/assets/news/store-windows/split.png)
![The command palette](/assets/news/store-windows/palette.png)
![The Light theme](/assets/news/store-windows/light.png)

## RC5 ב־Windows 11, נבדקה ידנית

RC5 עברה שני סבבי בדיקות ידניות על מכונת הבדיקה החדשה שלנו עם Windows 11 Enterprise 24H2.

### מה עובד

- **התקנה.** ה־`.msi` שהורד ב־Edge תואם ל־`SHA256SUMS`. Edge ו־SmartScreen מזהירים שהקובץ "isn't commonly downloaded" ושהמפרסם לא ידוע, כמצופה מקובץ לא חתום; Smart App Control לא חסם אותו. **About** מציג 0.1.0-rc.5.
- **shells מקומיים.** PowerShell ו־cmd בלשוניות, צבעים, חיפוש בהיסטוריית הגלילה, Ctrl+Shift+C / Ctrl+Shift+V. הדבקה בקליק ימני עובדת כשמפעילים אותה (**Settings › Terminal › Paste with the mouse**; כבויה כברירת מחדל).
- **לשוניות וחלוניות.** שינוי שם, שכפול, שינוי סדר, פיצול, **Close other tabs**, Ctrl+Shift+T, ולוח הפקודות עם Ctrl+Shift+P.
- **SSH, SFTP ו־tunnels.** התחברות עם מפתח, בדיקת ה־host key בחיבור הראשון (בלי בקשה אחרי כן), הורדה, העלאה עם האפשרויות של "הקובץ כבר קיים", הפניית פורט מקומית ו־proxy של SOCKS.
- **לוח ההעתקה ב־Remote Desktop.** טקסט בקירילית עובר לשני הכיוונים בין Mac ל־Windows בשלמותו.
- **ערכות נושא.** Dark, Light ו־High contrast; הגדלה, שחזור ופריסות ה־snap של Windows 11 (Win+Z).
- **ייצוא.** פלט המסוף נשמר כטקסט וכ־HTML.
- **זיכרון.** MyXterm עצמה השתמשה בכ־15 MB בלי לשוניות וב־149 MB עם 30 לשוניות PowerShell, ב־0% CPU בסרק; דיאלוג היציאה ספר את כל 30 ה־sessions.
- **הסרה.** **Settings › Apps** מסיר את התוכנה ושומר את ה־sessions השמורים שלכם.

גם לקוח ה־Remote Desktop המובנה התחבר ל־Windows 11 עם Network Level Authentication (NLA) בפעם הראשונה.

### מה מצאנו ואנחנו מתקנים ל־RC6

- **כרטיס ההתחברות ל־Remote Desktop:** Tab לא עבר בין שדה שם המשתמש לשדה הסיסמה; כששרת דורש NLA ולא הוקלדה סיסמה, השדות נעלמו; פרטי הזדהות שמורים יכלו לקבל את השם "RDP RDP …". תוקן ([#138](https://github.com/adramelech/MyXterm/pull/138)).
- **SSH:** אם קובץ המפתח של session לא קיים, MyXterm מבקשת סיסמה בשקט במקום לומר שהקובץ חסר.
- **לוח Files:** בשינוי שם של קובץ, Ctrl+A לא בוחר את השם הישן, ולכן השם החדש מתווסף אליו.
- **שורת הכותרת:** ב־Windows היא עוקבת אחר מצב ה־light או ה־dark של Windows, לא אחר ערכת הנושא של MyXterm.

### עדיין לא נבדק

- עדכון מתוך האפליקציה ב־Windows, וההפעלה הראשונה עם פרופיל ריק: רץ עכשיו.
- קנה מידה של 125% ו־150% בתצוגה: אי אפשר לשנות אותו דרך Remote Desktop.
- Narrator מעבר לבסיס, ו־60 לשוניות (במכונת הבדיקה יש 4 GB זיכרון).
- הפניית X11 ו־Remote Desktop למחשב אחר מתוך Windows.

מצאתם משהו? ספרו לנו ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
