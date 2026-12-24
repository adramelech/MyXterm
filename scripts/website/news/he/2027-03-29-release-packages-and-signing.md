---
title: חבילות release לכל מערכת הפעלה, ואילו מהן חתומות
slug: release-packages-and-signing
publish: 2027-03-29
summary: הרצת release אחת בונה חבילות ל־macOS, ל־Windows ול־Linux. אפליקציית ה־Mac חתומה ומאושרת (notarized); Windows ו־Linux עדיין לא. מה זה אומר, והתוכנית.
source: 0a95ac7cd203
---

מאז 28 בנובמבר 2026 תהליך ה־release של MyXterm מפיק חבילות התקנה אמיתיות, לא רק קובצי zip ([503740a](https://github.com/adramelech/MyXterm/commit/503740a)). ה־release candidate הראשון, [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1), יצא ממנו ב־3 בדצמבר 2026. הפוסט מתאר את המצב באותו יום.

## מה נבנה

מהרצה אחת של `release-build.yml`, בפרופיל `release` עם אופטימיזציית link-time מלאה:

| מערכת הפעלה | קבצים |
|---|---|
| Linux x86_64 | `.tar.gz`, `.deb`, `.rpm`, AppImage |
| macOS Apple silicon | `.zip` ו־`.dmg` (MyXterm.app עם קישור ל־Applications) |
| Windows x86_64 | `.zip`, `.msi` (התקנה לכל המכונה עם פריט בתפריט Start), ו־`.msix` ל־Microsoft Store |

קובץ `SHA256SUMS` אחד מכסה את כולם. ב־Linux יש desktop entry ומטא־דאטה של AppStream, והחלון מדווח על המזהה `org.myxterm.MyXterm` כדי שה־docks יקבצו אותו עם מפעיל האפליקציה ([d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)). כלי האריזה מקובעים לגרסאות מדויקות, וכלי ה־AppImage וה־runtime שלו נבדקים מול סכומי SHA-256 מתועדים לפני השימוש.

התהליך בודק את מה שהוא בונה: מטא־דאטה של החבילות, ה־AppImage, ה־`.dmg` אחרי mount, והתקנה, הפעלה והסרה של ה־MSI. מאז 3 בדצמבר כל חבילת Linux גם מופעלת פעם אחת, אחרי שהחבילות הניידות קרסו בהפעלה בבדיקות ה־release candidate ([#107](https://github.com/adramelech/MyXterm/pull/107)).

דחיפת תג `v*` מסתיימת ב־pre-release בסטטוס **טיוטה**, שנשאר פרטי עד שמישהו סוקר ומפרסם אותו ידנית. כל מיזוג ל־main מפיק גם build לתצוגה מקדימה, המסומן כ־build בדיקה.

## מה חתום

- **macOS: חתום ומאושר (notarized).** מאז build 0bbbf8d ב־3 בדצמבר 2026, האפליקציה וה־`.dmg` חתומים ב־Developer ID של הפרויקט ומאושרים על ידי Apple, כשהכרטיס (ticket) מוצמד ([#98](https://github.com/adramelech/MyXterm/pull/98), [חדשות](/news/mac-signed-and-notarized)). לחיצה כפולה פותחת את האפליקציה.
- **Windows: עדיין לא.** SignPath Foundation, שחותמת פרויקטי קוד פתוח בחינם, דחתה את הבקשה מ־28 בנובמבר 2026: לפרויקט עדיין לא הייתה מספיק נראות ציבורית. נגיש בקשה שוב. בינתיים SmartScreen מציג "Unknown publisher". MyXterm נמצא ב־[Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P): Microsoft חותמת על מה שה־Store מספק, ולכן התקנה מה־Store באה בלי אזהרה.
- **Linux: עדיין לא.** החבילות לא חתומות ב־GPG. מאגרי apt ו־dnf חתומים ו־Flathub אפשריים בהמשך.
- **הודעות עדכון: חתומות.** הקובץ שהאפליקציה קוראת כדי לגלות גרסאות חדשות, `latest.json`, חתום במפתח ה־release של הפרויקט, והאפליקציה בודקת את החתימה ([#94](https://github.com/adramelech/MyXterm/pull/94)). RC1 הוא ה־release הראשון עם זה.

התוכנית והסטטוס שלה ב־[SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md).

## עד אז

בדקו כל הורדה מול `SHA256SUMS`. ב־Windows, "More info > Run anyway" מקובל עבור קובץ שאימתתם את ה־checksum שלו. אל תכבו את SmartScreen או את Gatekeeper כדי להריץ את MyXterm.
