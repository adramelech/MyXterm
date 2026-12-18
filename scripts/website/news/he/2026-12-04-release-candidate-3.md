---
title: MyXterm 0.1.0-rc.3: חיבור מחדש בטוח יותר ב־PROD ועורך session שאפשר להפעיל במקלדת בלבד
slug: release-candidate-3
publish: 2026-12-04
kind: announcement
summary: RC3: חיבור מחדש ב־PROD דורש שתי לחיצות, Tab מגיע לכל שדה בעורך ה־session, כרטיסי קונפליקט קבצים ברורים יותר וצבעים בניגודיות גבוהה יותר.
source: 232b734bf2ec
---

[MyXterm v0.1.0-rc.3](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.3) פורסמה ב־GitHub ב־4 בדצמבר 2026, מיד אחרי [RC2](/news/release-candidate-2). היא מתקנת את מה שבדיקות ידניות של RC1 ו־RC2 ב־macOS מצאו, רובו במקומות שבהם טעות עולה הכי ביוקר: sessions של production והמקלדת. זו עדיין גרסת pre-release, וה־release candidate החדשה ביותר.

## הורדה ובדיקה

ב[דף הגרסה](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.3): `.dmg` ו־`.zip` ל־Macs עם Apple silicon, `.msi` ו־`.zip` נייד ל־Windows x64, `.deb`, `.rpm`, AppImage ו־`.tar.gz` ל־Linux x64. אפליקציית ה־Mac חתומה ומאושרת על ידי Apple; קובצי Windows ו־Linux עדיין לא חתומים דיגיטלית. בדקו כל קובץ מול `SHA256SUMS` ([איך](/articles/is-myxterm-safe-to-install)).

## תוקן

### חיבור מחדש ב־PROD דורש שתי לחיצות

אחרי ניתוק החיבור, לחיצה אחת על **R** או קליק אחד על **Reconnect** חיברו שוב session של PROD. עכשיו הלחיצה הראשונה רק מזמינה (arm) והסרגל אומר "PROD: press R again or click Reconnect". **Enter** לבדו לא מחבר מחדש PROD לעולם, ו־**Esc** מבטל את ההזמנה. sessions אחרים עדיין מתחברים מחדש בלחיצה אחת ([#124](https://github.com/adramelech/MyXterm/pull/124)). לשונית PROD "קרה" מ־workspace עוברת כעת עם **Tab** רק בין הכרטיס שלה ל־**Connect**.

### Tab מגיע לכל שדה בעורך ה־session

ב־**New session**, Tab דילג על שם המשתמש והפורט ואז הסתובב סביב צ'יפי הסביבה, כך שאי אפשר היה ליצור session בלי העכבר. כעת Tab עוקב אחר הסדר שעל המסך, ומקשי החצים בוחרים בתוך קבוצת צ'יפים ([#128](https://github.com/adramelech/MyXterm/pull/128)).

### כרטיסי קונפליקט קבצים אומרים איפה, ו־Esc עובד

כשהורדה או העלאה פוגשת קובץ קיים, הכרטיס מציין את `user@host:port`, משאיר את שם הקובץ שלם ומקצר רק את התיקייה. **Esc** משיב בלחצן הבטוח (Skip, או Cancel במחיקה). תווי בקרה ותווים דו־כיווניים בשמות מרוחקים מוצגים ולא מפורשים, כך ששם מתוחכם לא יכול להסוות את עצמו ([#127](https://github.com/adramelech/MyXterm/pull/127)).

### הסרת סימון PROD שואלת באופן גלוי

השמירה השנייה הייתה מכוונת אבל קל לפספס אותה. הלחצנים נקראים כעת **Confirm save** ו־**Confirm & connect** ([#127](https://github.com/adramelech/MyXterm/pull/127)).

### סגירת shell מקומי עסוק שואלת שוב

RC2 יכולה הייתה לסגור shell שמריץ תוכנית בלי לשאול. תוקן ([#122](https://github.com/adramelech/MyXterm/pull/122)).

## נוסף

- **Reopen closed tab** בתפריט הלשונית, עבור עשר הלשוניות האחרונות, וסיכום לפני שייבוא כותב משהו ([#122](https://github.com/adramelech/MyXterm/pull/122)).

## שופר

- **ניגודיות גבוהה:** כל צבע במסוף מגיע ליחס של 7:1 לפחות; אפשר לבטל **F2 rename** ([#122](https://github.com/adramelech/MyXterm/pull/122)).
- בדיקות הגרסה על החבילות כבר לא יכולות לעבור במקרה ([#121](https://github.com/adramelech/MyXterm/pull/121)).

## בעיות ידועות ב־RC3

- **Open all** על תיקייה הפעיל את כל החיבורים בבת אחת במקום ארבעה בכל פעם, וסיסמה שנוצלה עד תום לא עצרה את השאר ([#130](https://github.com/adramelech/MyXterm/pull/130)).
- עם כ־47 לשוניות פתוחות ב־macOS, לשונית חדשה עלולה הייתה להיכשל עם "Too many open files" ([#129](https://github.com/adramelech/MyXterm/pull/129)).

שני התיקונים מוזגו ונמצאים ב־[builds של גרסת התצוגה המקדימה](https://github.com/adramelech/MyXterm/releases), ויהיו ב־release candidate הבאה.

## מה נבדק ומה עדיין לא

- נבדק ידנית: RC3 ב־macOS (הבדיקה הזו מצאה את הבעיות הידועות), וה־`.deb` של RC3 ב־Ubuntu 26.04 תחת X11: מסוף, לוח ההעתקה, קלט בקירילית, קנה מידה 2×, ערכת נושא כהה.
- לתיקונים שלמעלה יש בדיקות אוטומטיות; כרטיס הקונפליקט עדיין לא נוסה מול שרת SFTP אמיתי.
- לא נבדק ידנית: Windows (CI בלבד), Wayland, Macs עם Intel.

מנהלים הרבה sessions של SSH? ה[מדריך](/docs/guides/manage-many-ssh-sessions) שלנו מכסה תיקיות וסביבות. ספרו לנו מה מצאתם ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
