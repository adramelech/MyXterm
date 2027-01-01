---
title: MyXterm 1.0 זמין עכשיו ב-Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: Microsoft אישרה את MyXterm 1.0.0: הגרסה היציבה ל-Windows 11, בחינם, חתומה על ידי Microsoft וללא אזהרת SmartScreen.
source: 7f12c5a7d45d
---

Microsoft אישרה את **MyXterm 1.0.0**, והיא זמינה ב-Microsoft Store מאז 1 בינואר 2027: [להורדת MyXterm מ-Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). זו הגרסה היציבה, בחינם כמו בכל דרך אחרת. Microsoft חותמת על הגרסה הזאת, ולכן SmartScreen לא מזהיר בהתקנה. נדרש Windows 11.

![MyXterm: עץ החיבורים משמאל, מסוף SSH באמצע ולוח הקבצים (SFTP) מימין.](/assets/shots1120/v1-workstation-dark.png)

## אם MyXterm מה-Store כבר מותקן אצלכם

עד עכשיו הייתה ב-Store גרסה 0.1.5. הגרסה החדשה מגיעה מעצמה, ואין צורך לעשות דבר. אם לא רוצים לחכות, אפשר לחפש עדכונים ביישום Store. החיבורים, ההגדרות והסיסמאות השמורות נשארים במקומם.

## מה חדש לעומת 0.1.5

- **שולחן עבודה מרוחק** דרך [Remote Desktop Gateway](/articles/rd-gateway-client-mac-windows-linux) ועל [כמה מסכים](/articles/rdp-multiple-monitors-mac-windows), עם צליל ותיקיות משותפות אם תאשרו אותם.
- **FTP, FTPS ואחסון S3** ב-Commander בעל שני הלוחות, לצד SFTP.
- **ניטור השרת**: עומס, זיכרון, דיסק ורשת של שרת Linux תוך כדי עבודה, בלי להתקין דבר על השרת.
- **מסופי מנהל**: שורת הפקודה ו-PowerShell בחלון נפרד, עכשיו גם בגרסת ה-Store.
- **שרת X ל-Windows**, ניסיוני וכבוי עד שמפעילים אותו לחיבור מסוים.

את השאר, עם תמונות, תמצאו ב[חדשות על 1.0](/news/myxterm-1-0-0), וב[הערות הגרסה](/docs/changelog#v1.0.0) מופיע כל שינוי.

## ה-Store או הורדה רגילה?

- **Microsoft Store**: Windows 11, חתימה של Microsoft, עדכונים דרך ה-Store. אין בה מצב נייד ואין פריט לתיקיות בתפריט של סייר הקבצים.
- **‎.zip, ‎.msi, Scoop ו-Chocolatey**: Windows 10 ו-11. הקבצים האלה עדיין לא חתומים, ולכן SmartScreen מזהיר לפני ההפעלה הראשונה. השלבים מופיעים ב[דף ההורדה ל-Windows](/download-windows).

ההורדות הרגילות כבר בגרסה 1.0.1. היא מתקנת בעיקר את העדכון של ה-zip הנייד, שגרסת ה-Store לא משתמשת בו. Microsoft בודקת כל גרסה לפני הפרסום, ולכן ה-Store עשוי לפגר בכמה ימים.

## ספרו לנו

משהו בגרסת ה-Store מתנהג אחרת ממה שציפיתם? פתחו [דיון ב-GitHub](https://github.com/adramelech/MyXterm/discussions) או [דווחו על בעיה](https://github.com/adramelech/MyXterm/issues). בדרך כלל אנחנו מתקנים תוך שעות עד ימים.
