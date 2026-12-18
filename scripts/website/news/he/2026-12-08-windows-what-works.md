---
title: "לקוח SSH חינמי ל־Windows: MyXterm 0.1.0"
slug: windows-what-works
publish: 2026-12-08
kind: announcement
summary: MyXterm 0.1.0, לקוח SSH חינמי עם SFTP ל־Windows 10 ו־11: MSI, zip או Scoop, לשוניות PowerShell ו־WSL, RDP, ומה שעדיין לא נבדק.
image: assets/os/windows-hosts-dark.png
image_alt: דף Hosts ב־Windows 11 עם sessions שמורים המסומנים PROD, STG ו־LAB, ערכת נושא כהה.
image_caption: Windows 11, 6 בדצמבר 2026. hosts להדגמה בכתובות של תיעוד.
source: c871430e8463
---

MyXterm 0.1.0 הוא לקוח SSH חינמי בקוד פתוח עם דפדפן SFTP ל־Windows 10 ו־11 במחשבי x64. הפוסט הזה הוא הגרסה הקצרה: מה עובד, איך מתקינים ומה עדיין לא נבדק. כל הפרטים, מלשוניות WSL ועד פורטי COM, נמצאים במדריך החדש [MyXterm ב־Windows](/articles/myxterm-on-windows).

## התקנה

- **מתקין:** ה־`.msi` מתקין לכל המשתמשים ב־`C:\Program Files\MyXterm` ומשדרג במקום. להתקנה שקטה: `msiexec /i <file>.msi /qn`.
- **נייד:** ה־`.zip` לא צריך מתקין ולא הרשאות מנהל. ה־sessions, ההגדרות וה־hosts המהימנים נשארים בתיקיית `data` לצד `myxterm.exe`, כך שהוא רץ גם מהתקן USB.
- **Scoop:** `scoop bucket add myxterm https://github.com/adramelech/scoop-bucket`, ואחר כך `scoop install myxterm/myxterm`.
- **Microsoft Store:** הוגש ב־4 בדצמבר ועדיין בהסמכה.

קבצי Windows עדיין לא חתומים דיגיטלית, ולכן SmartScreen מציג ”Windows protected your PC”. בדקו את הקובץ מול `SHA256SUMS`, ואז בחרו **More info** ו־**Run anyway**. כל הקבצים נמצאים ב[דף ההורדה](/download-windows).

## מה עובד

- **לשוניות מקומיות:** PowerShell 7 או Windows PowerShell כברירת מחדל; cmd, Git Bash, MSYS2, Cygwin וכל הפצת WSL בבורר ה־shell.
- **SSH:** המנוע המובנה כברירת מחדל, כי לקוח ה־OpenSSH שב־Windows לא יכול לחלוק חיבור אחד בין חלוניות; אפשר לבחור את ה־OpenSSH של המערכת לכל session. ה־host keys נבדקים בחיבור הראשון ונשמרים באותו קובץ `known_hosts` של OpenSSH.
- **קבצים ו־Commander:** SFTP לצד המסוף על אותו חיבור, והעתקה דו־חלונית בין המחשב לשרת.
- **Remote Desktop** בלשונית (עדיין ניסיוני), או באפליקציה חיבור שולחן עבודה מרוחק (Remote Desktop Connection) אם מעדיפים. VNC נפתח בצופה ה־VNC שלכם; לשונית VNC מובנית נמצאת ב[מפת הדרכים](/roadmap). קונסולות טוריות בפורטי COM.
- **סיסמאות** ב־Windows Credential Manager, ולעולם לא בקובץ.
- **קיצורי מקלדת** עם Ctrl+Shift, כמו ב־Windows Terminal. תווי AltGr כמו @ ו־{ עובדים במסופים.

כל גרסה מאז 0.1.0-rc.1 נבדקה ידנית ב־Windows 11 וב־Windows Server 2022 לפני הפרסום, כולל SSH, SFTP ו־Remote Desktop. ב־release candidate 5 זה כלל את המתקין, לשוניות PowerShell ו־cmd, פיצולים, SSH עם מפתח, SFTP, הפניית פורט ו־SOCKS proxy. צילומי המסך האלה הם מ־Windows 11 ב־6 בדצמבר, עם SSH לאותו מחשב:

![שתי חלוניות PowerShell בלשונית אחת, כל אחת מסומנת LOCAL](/assets/os/windows-terminal-split-dark.png)
![כרטיס host key חדש עם ה־fingerprint מסוג SHA256 והכפתורים Trust and save, Trust once ו־Cancel](/assets/os/windows-hostkey-dark.png)
![מסוף SSH עם חלונית Files (SFTP) לצידו](/assets/os/windows-files-dark.png)
![Commander: המחשב הזה והשרת זה לצד זה, עם העתקה מאומתת](/assets/os/windows-commander-dark.png)
![סגירת לשונית PROD שואלת קודם](/assets/os/windows-prod-strip-dark.png)

## מגבלות ידועות

- עדיין אין חתימה דיגיטלית, ואין build ל־ARM64.
- עדיין לא נבדק ידנית ב־Windows: serial עם מתאם אמיתי, הפניית X11, קנה מידה של תצוגה ב־125% וב־150%, ועדכון מתוך האפליקציה.
- קיצורים עם Shift ומקש פיסוק עוקבים אחרי הפריסה האמריקאית: בפריסה גרמנית, Ctrl+Shift+, לא פותח את Settings.

## ספרו לנו

מצאתם בעיה, או משהו שעובד אחרת במחשב שלכם? פתחו [דיון ב־GitHub](https://github.com/adramelech/MyXterm/discussions) או [issue](https://github.com/adramelech/MyXterm/issues). רוב התיקונים יוצאים תוך שעות עד ימים.
