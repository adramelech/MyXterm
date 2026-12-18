---
title: הפעלה ראשונה על Windows Server נקי, ושני הבאגים שהיא חשפה
slug: first-run-on-clean-windows
publish: 2027-03-22
summary: ה־build הראשון של MyXterm על Windows Server 2022 חדש לא עלה. למה ה־CI לא ראה את זה, איך זה תוקן, ומה נבדק מאז ב־Windows.
source: bfd76180a56d
---

MyXterm נבנה ל־Windows בכל הרצת CI. אבל בנייה אינה הרצה על מכונה שאיש לא הכין לפיתוח. ב־28 בנובמבר 2026 הועתקה גרסת תצוגה מקדימה לא חתומה מ־CI למכונה וירטואלית נקייה עם Windows Server 2022 במעבדה. היא חשפה מיד שני באגים.

## באג 1: "VCRUNTIME140.dll was not found"

האפליקציה לא עלתה בכלל. קובץ ההרצה קושר ל־C runtime של Microsoft כ־DLL נפרד, וב־Windows Server נקי אין את ה־redistributable הזה.

למה ה־CI לא תפס את זה? ה־CI כבר הריץ בדיקת הפעלה, `myxterm --version`, ב־Windows. אבל ה־runners של GitHub ל־Windows מגיעים עם Visual C++ redistributable מותקן מראש, ולכן הבדיקה עברה על מכונה שלעולם לא הייתה מראה את הבעיה.

## באג 2: חלון קונסולה

הבאג השני היה קוסמטי, אבל מציק. חלון קונסולה שחור נפתח לצד האפליקציה, כי קובץ ההרצה נבנה כתוכנית קונסולה.

## התיקון

שניהם תוקנו באותו יום ב־[ae3070e](https://github.com/adramelech/MyXterm/commit/ae3070e):

- ה־C runtime מקושר עכשיו סטטית ב־Windows, בהגדרה ב־`.cargo/config.toml`. משימות ה־CI וה־release מעבירות את אותו דגל במפורש, כי הגדרת `RUSTFLAGS` במשימה מחליפה את הדגלים של קובץ ההגדרות.
- builds בסגנון release משתמשים ב־Windows GUI subsystem, כך שלא נפתחת קונסולה.
- משימת ה־CI של שולחן העבודה **נכשלת אם `myxterm.exe` עדיין מייבא את `VCRUNTIME140.dll`**. זו בדיקה שאינה תלויה במה שמותקן במקרה ב־runner.

הגרסה השבורה עדיין ב־GitHub Releases, מסומנת כשבורה ב־Windows נקי. הגרסה המתוקנת היא [preview-ae3070e](https://github.com/adramelech/MyXterm/releases/tag/preview-ae3070e), והיא אומרת בבירור שזה build בדיקה לא חתום ולא גרסת release.

## מה נבדק אחר כך

הגרסה המתוקנת הורצה על אותה מכונה וירטואלית ([f8e6b01](https://github.com/adramelech/MyXterm/commit/f8e6b01) מתעד את התוצאה). Windows SmartScreen הזהיר מפני מפרסם לא מוכר, וזה צפוי ב־build לא חתום. MyXterm עלה בדף ההפעלה הראשונה של Hosts. לשונית PowerShell מקומית עבדה מעל ConPTY, עם prompt וקלט תקין.

זה כל מה שנבדק על המכונה הזו. נכון ל־28 בנובמבר 2026, SSH ו־RDP מה־build של Windows, מתקין ה־MSI ומכונת Linux נקייה **לא** נבדקו ידנית. הם רשומים כפתוחים תחת APP-102 ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).

## מוסכמות Windows שכבר קיימות

חלק מהעבודה על Windows נכנס קודם, ב־27 בנובמבר ([c850b28](https://github.com/adramelech/MyXterm/commit/c850b28)). קיצורי האפליקציה משתמשים ב־Ctrl+Shift כך ש־Ctrl+אות רגיל נשאר ל־shell, Alt+1 עד 9 מחליף לשוניות, ו־Shift+Insert ו־Ctrl+Insert מדביקים ומעתיקים. ה־shell המקומי הוא PowerShell, וה־OpenSSH של המערכת נלקח מ־System32. בדיקה מנתחת כל קיצור, אחרי ששיוך שגוי פעם הקריס את האפליקציה בהפעלה. בוחר ה־Local shell מציג גם PowerShell 7 ו־5, cmd, Git Bash, MSYS2, Cygwin והפצות WSL ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9)). ב־Windows, sessions חדשים של SSH משתמשים כברירת מחדל במנוע המובנה, כי ה־OpenSSH המצורף לא יכול לשתף חיבור אחד בין חלוניות.

המסקנה פשוטה: בדיקת הפעלה ב־CI מוכיחה שהקובץ רץ על runner של CI, ותו לא. הבדיקה האמיתית היא מכונה נקייה.
