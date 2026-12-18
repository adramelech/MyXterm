---
title: MyXterm 0.1.0-rc.4: עשרות לשוניות בלי "Too many open files", ו־Open all ארבעה בכל פעם
slug: release-candidate-4
publish: 2026-12-04
kind: announcement
summary: RC4 מרימה את מגבלת הקבצים הפתוחים, כך שעשרות לשוניות כבר לא נכשלות עם "Too many open files", ו־Open all באמת מתחבר לארבעה hosts בכל פעם.
source: 9892a38e69b1
---

[MyXterm v0.1.0-rc.4](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.4) פורסמה ב־GitHub ב־4 בדצמבר 2026. היא מתקנת את שתי הבעיות הידועות של [RC3](/news/release-candidate-3), ששתיהן נמצאו בבדיקה ידנית של RC3 ב־macOS, ולא משנה שום דבר אחר. זו עדיין גרסת pre-release: אין עדיין גרסה יציבה.

## הורדה ובדיקה

ב[דף הגרסה](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.4): `.dmg` ו־`.zip` ל־Macs עם Apple silicon, `.msi` ו־`.zip` נייד ל־Windows x64, `.deb`, `.rpm`, AppImage ו־`.tar.gz` ל־Linux x64. אפליקציית ה־Mac חתומה ומאושרת על ידי Apple; קובצי Windows ו־Linux עדיין לא חתומים דיגיטלית, ולכן Windows SmartScreen מזהיר. בדקו כל קובץ מול `SHA256SUMS` ([איך](/articles/is-myxterm-safe-to-install)).

## תוקן

### עשרות לשוניות בלי "Too many open files"

עם 47 לשוניות פתוחות (30 sessions של SSH מ־**Open all** ו־17 shells מקומיים), ה־shell המקומי הבא נכשל עם "Too many open files (os error 24)", וגם בניסיון חוזר. אפליקציית Mac שהופעלה מה־Finder או מה־Dock מקבלת מגבלה רכה של 256 קבצים פתוחים, ו־MyXterm מעולם לא הרימה אותה, בעוד שכל לשונית מסוף מחזיקה כמה file descriptors. עכשיו MyXterm מרימה בעת ההפעלה את המגבלה הרכה של עצמה, עד המגבלה הקשיחה אך לא יותר מ־10,240, ב־macOS וב־Linux. היא לעולם לא מורידה את המגבלה ולעולם לא נכשלת בהפעלה בגללה. ל־Windows אין מגבלה כזו ([#129](https://github.com/adramelech/MyXterm/pull/129)).

### Open all מתחבר לארבעה hosts בכל פעם

**Open all** על תיקייה של 12 hosts אמר שארבעה מתחברים ושמונה ממתינים, ובכל זאת השרת ראה את כל 12 החיבורים לפני שהוקלדה סיסמה כלשהי. כשסיסמה נכשלה שוב ושוב, שום דבר לא עצר. ארבעה בכל פעם חשוב ברשתות אמיתיות: OpenSSH מתחיל לסרב לחיבורים לא מאומתים מעבר להגדרה `MaxStartups` שלו, וסיסמה שגויה אחת שנוסתה על הרבה hosts יכולה לנעול חשבון. עכשיו לשונית שומרת על מקומה עד שההתחברות שלה מסתיימת: מחוברת, נכשלה, נגמרו הניסיונות, נותקה או נסגרה. גם בקשת סיסמה שעדיין פתוחה שומרת על המקום. התחברות שנכשלה עוצרת את השאר, עם **Resume** ו־**Cancel the rest**, גם אם סגרתם את הסרגל הזה. sessions של PROD לעולם לא מצטרפים לתור ([#130](https://github.com/adramelech/MyXterm/pull/130)).

## שופר

- כל לשונית מסוף משתמשת ב־file descriptor אחד פחות: 4 במקום 5 ב־macOS, נמדד בבדיקה ([#129](https://github.com/adramelech/MyXterm/pull/129)).
- אם המגבלה מושגת בכל זאת, ההודעה מציינת אותה ואת מספר המסופים הפתוחים, ומציעה לסגור לשוניות.
- **Open all** מושהה ללא כל פעולה בתהליך עוצר את הטיימר שלו, כך שחלון סרק לא עושה עבודה ([#130](https://github.com/adramelech/MyXterm/pull/130)).

## נוסף

- `MYXTERM_DEBUG_FDS=1` מדפיס את מגבלת הקבצים הפתוחים לפני ההרמה ואחריה, לדוחות באגים.

## עדיין לא נבדק

- לשני התיקונים יש בדיקות רגרסיה: אחת מורידה את המגבלה ל־256 ואז פותחת 70 sessions של מסוף מקומי; השנייה סופרת חיבורים שהתקבלו במעבדה מדומה ונכשלת עם 12 במקום 4 על הקוד הישן.
- עדיין לא נבדק שוב ידנית: האפליקציה החתומה מה־Finder עם 47 לשוניות אמיתיות או יותר, ו־**Open all** מול שרת SSH אמיתי עם סיסמה שגויה.
- Windows ו־Linux: CI בלבד עבור התיקונים האלה.

עובדים עם מצאי גדול? עיינו במדריך שלנו ל[ניהול הרבה sessions של SSH](/docs/guides/manage-many-ssh-sessions), וספרו לנו מה מצאתם ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
