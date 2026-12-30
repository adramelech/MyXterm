---
title: בקרוב ב־MyXterm: RDP ל־Windows Server 2012 R2 והתחברויות SSH לקבצים בלבד
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: מוזג אחרי MyXterm 1.0.1: שולחן עבודה מרוחק לשרתי Windows ישנים, התחברויות SSH שפותחות רק קבצים, והחלפת אישור שהשתנה.
source: a622c86232ef
---

שלושה ימים אחרי [MyXterm 1.0.1](/news/myxterm-1-0-1), הרשימה לגרסה הבאה התארכה. חלק גדול ממנה נכתב בידי @bolausson. שום דבר מזה עדיין לא בגרסה שפורסמה: 1.0.1 היא עדיין החדשה ביותר, וגרסת התצוגה המקדימה האחרונה, מ־28 בדצמבר, קודמת לשינויים האלה.

## נוסף

- **התחברויות SSH שפותחות רק קבצים** ([#516](https://github.com/adramelech/MyXterm/pull/516)). יש חשבונות שמותר להם להעביר קבצים אבל אין להם מסוף. MyXterm ביקשה קודם מסוף, וההתחברות הסתיימה בשגיאה. עכשיו “Open as: Files only” בעורך ההתחברות פותח ישר את שתי חלוניות הקבצים. כששרת סוגר את המסוף מיד, הלשונית מציעה “Open files”.
- **החלפת אישור שהשתנה** ([#530](https://github.com/adramelech/MyXterm/pull/530)). Windows מחדשת את אישור שולחן העבודה המרוחק שלה בערך כל חצי שנה. MyXterm עוצרת אז, וכך צריך, אבל כדי להמשיך היה צריך לערוך קובץ. עכשיו יש בהודעה “Replace certificate…”: היא מציגה את שני ה־fingerprints ושואלת פעם נוספת. בשרת PROD מקלידים את הסוף של ה־fingerprint החדש. זה פועל ב־RDP, ב־RD Gateway, ב־FTPS וב־S3.
- **יותר מקום בחלון**, מאת @bolausson. לרשימת ההתחברויות ולחלונית הקבצים יש ידית שמסתירה אותן או משנה את הרוחב ([#522](https://github.com/adramelech/MyXterm/pull/522)), לרשימת ההעברות יש גובה משלה ([#531](https://github.com/adramelech/MyXterm/pull/531)), ורשימת התחברויות צפופה מציגה יותר שורות ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **פחות חיפושים**, מאת @bolausson. את התיקייה ואת פרטי הכניסה השמורים בוחרים מרשימה עם חיפוש ([#518](https://github.com/adramelech/MyXterm/pull/518)), ותפריט משנה אחד מרכז את כל אפשרויות הייבוא ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **העתקת טקסט מהודעות**, מאת @bolausson: שגיאה או fingerprint, ישר מההודעה ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## תוקן

- **שולחן עבודה מרוחק ל־Windows Server 2012 R2 ול־2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). עם האישור ש־Windows יוצרת בעצמה, השרתים האלה מציעים רק צפנים ישנים, והחיבור נקטע במהלך לחיצת היד של TLS. עכשיו MyXterm מציעה אחד מהם כברירה אחרונה, ולכן שרתים חדשים יותר ממשיכים להשתמש בטובים יותר. במקרה כזה הלשונית מציגה “Old cipher”. ב־Windows Server 2008 R2 נדרש גם העדכון KB3080079 של Microsoft.
- **סגירת לשונית יכלה לקטוע העתקה** ([#527](https://github.com/adramelech/MyXterm/pull/527)), תוקן בידי @bolausson. אם ה־shell הסתיים כשקבצים עדיין הועתקו, הלשונית נסגרה בלי לשאול. עכשיו היא שואלת.
- **צבעים קריאים** ([#530](https://github.com/adramelech/MyXterm/pull/530)). טקסט על רקע צבעוני, כמו ב־Midnight Commander או ב־htop, קריא בכל ערכת צבעים.

## עדיין לא נבדק

- התיקון ל־RDP נוסה עם Windows Server 2022 שהוגבל לצפנים של 2012 R2, לא עם 2012 R2 או 2008 R2 אמיתיים.
- החלפת אישור נוסתה ידנית עם FTPS ועם שולחן עבודה מרוחק, לא עם RD Gateway או S3.
- גובה רשימת ההעברות, הרשימה הצפופה, ההעתקה מהודעות והשאלה לפני סגירה נוסו ידנית ב־Windows 11 בלבד.

## עד הגרסה הבאה

שרת Windows ישן מנתק את החיבור כבר היום? לחצו על “Open in system client” בלשונית שולחן העבודה המרוחק: התוכנה של המערכת תתחבר במקום. אם אישור השתנה, השוו קודם את ה־fingerprint. ההודעה מציינת איזו שורה להסיר מ־`cert_pins.txt`.

שולחן עבודה מרוחק ב־MyXterm חדש לכם? קראו על [RDP ב־Mac](/articles/free-rdp-client-mac) או [דרך RD Gateway](/articles/rd-gateway-client-mac-windows-linux). על קבצים אפשר לקרוא במאמר [SFTP ליד המסוף](/articles/sftp-side-panel-ssh-terminal).

עדיין פועל אצלכם Windows Server 2012 R2 אמיתי? ספרו לנו איך הלך ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions), או [פתחו issue](https://github.com/adramelech/MyXterm/issues). אנחנו בדרך כלל מתקנים בתוך שעות עד ימים.
