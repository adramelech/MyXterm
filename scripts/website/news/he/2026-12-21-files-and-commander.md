---
title: Files ו־Commander הדו־חלונית
slug: files-and-commander
publish: 2026-12-21
summary: SFTP על החיבור של המסוף עצמו, העברות שמאומתות לפני שהן נחשבות גמורות, ו־Commander דו־חלוניתי עם מקשים של Total Commander.
source: f5ae291d08c0
---

כשפותחים לשונית SSH ב־MyXterm, ה־Files dock שלצדה עובד על אותו חיבור: בלי התחברות שנייה ובלי שאלת host key שנייה. הפוסט הזה מסביר איך זה עובד ומה המשמעות של "גמור" בהעברה.

## Files על החיבור של הלשונית עצמה

הגרסה הראשונה נוספה ב־27 בנובמבר 2026 והשתמשה ב־control socket של OpenSSH של המערכת ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)). ב־28 בנובמבר היא קיבלה גם את מנוע ה־SSH המובנה, שבו SFTP נפתח כערוץ חדש על החיבור של הלשונית ([588d0bf](https://github.com/adramelech/MyXterm/commit/588d0bf)). אם הערוץ הזה נכשל, רק Files מדווח על כך ומציע Reconnect. המסוף ממשיך לעבוד.

Files גם נפתח עכשיו מעצמו. אחרי ש־shell של לשונית SSH למעלה, MyXterm מנסה SFTP בשקט. בשרת Linux או Unix ה־dock נפתח על תיקיית הבית שלכם. בסוויץ', בראוטר או בפיירוול בלי SFTP הוא נשאר סגור, בלי שגיאה. אם פותחים אותו שם ידנית, הוא אומר "This device has no SFTP". View > "Open Files automatically" מכבה את זה.

ה־dock קשור ל־host ולזהות מפורשים. הוא אף פעם לא מנחש איפה אתם נמצאים לפי טקסט ה־prompt.

## מה פירוש העברה שהסתיימה

העברה מדווחת כגמורה רק אחרי שנבדקה ([b58a6f4](https://github.com/adramelech/MyXterm/commit/b58a6f4), [f7290fc](https://github.com/adramelech/MyXterm/commit/f7290fc)):

1. הנתונים נכתבים לקובץ זמני חדש, אקראי ומוסתר, ליד היעד. קובץ קיים לעולם לא נכתב.
2. נבדקים הגודל וזמן השינוי. אימות SHA-256 פעיל כברירת מחדל: הוא מריץ `sha256sum` או `shasum` דרך אותו חיבור, עם הנתיב ב־stdin ולעולם לא בשורת הפקודה.
3. רק אז הקובץ עובר למקומו. שם חדש לא יכול לדרוס קובץ שהופיע בינתיים, והחלפה שומרת על ההרשאות של הקובץ הישן.

אם היעד קיים, כרטיס מציין את ה־host ואת הנתיב המלא, עם הגודל והתאריך בשני הצדדים. הוא מציע Skip, ‏Rename, ‏Newer only ו־Overwrite, עם "apply to all" לכל האצווה ([101c56d](https://github.com/adramelech/MyXterm/commit/101c56d)). תיקיות מועתקות עם כל מה שבתוכן, קישורים לעולם לא נעקבים, והסריקה נעצרת ב־100,000 פריטים או ב־64 רמות ואומרת זאת ([170bbf8](https://github.com/adramelech/MyXterm/commit/170bbf8)).

## ה־Commander

ב־28 בנובמבר הגיע Tools > "Open in Commander" ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2)). הוא פותח לשונית עם המחשב הזה משמאל והשרת מימין, על החיבור הקיים של לשונית ה־SSH. המקשים הם של Total Commander: ‏Tab מחליף חלונית, ‏F5 מעתיק, ‏F6 מעביר, ‏F7 יוצר תיקייה, ‏F8 מוחק ו־F2 משנה שם. אפשר גם לגרור קבצים בין החלוניות.

כל העתקה, העברה ומחיקה מציגות כרטיס שמציין את שני הצדדים, וב־production הן דורשות לחיצה שנייה. העברה מסירה כל מקור רק אחרי שההעתק שלו אומת. מחיקה מקומית עוברת לפח ב־macOS 15 ואילך, וב־Linux כש־`gio` מותקן. במקומות אחרים הכרטיס אומר שהמחיקה סופית. Files וה־Commander חולקים תור העברות אחד, וכל אחד לוקח את הסביבה שלו מהחלונית שלו ([01089ff](https://github.com/adramelech/MyXterm/commit/01089ff)).

## מגבלות

נכון ל־28 בנובמבר 2026, SFTP ב־Windows דורש את המנוע המובנה, ועדיין אף אחד לא בדק את ה־Commander בעין ב־Windows או ב־Linux. יכולות ההעברה מסומנות partial (‏SFTP-001, ‏SFTP-005 ו־XFER-002 ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml)).
