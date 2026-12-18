---
title: איפה MyXterm עומד, ואיך לעזור
slug: roadmap-and-contributing
publish: 2027-04-12
summary: הפוסט האחרון בסדרה הראשונה: מה אומר מעקב היכולות, איך נראית מפת הדרכים לקראת 1.0, והתרומות שעוזרות הכי הרבה כרגע.
source: fd4c57dcd3d4
---

זה הפוסט השבועי העשרים. הסדרה התחילה בדף Hosts ועברה דרך SSH, קבצים, tunnels, קונסולות, logging ו־releases. כל פוסט תיאר את מה שהיה קיים בזמן כתיבתו, ב־28 בנובמבר 2026, עם ה־commits שמאחוריו. הפוסט הזה לוקח צעד אחורה.

## סופרים בכנות

MyXterm עוקב אחרי כל יכולת מתוכננת בקובץ אחד קריא למכונה, [docs/features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml), שגם מזין את טבלאות היכולות באתר. ב־28 בנובמבר 2026 הוא כלל 200 יכולות:

- 53 חלקיות: הן עובדות, אבל לא כל פריטי הקבלה מתקיימים או מאומתים;
- 1 בתהליך;
- 146 מתוכננות;
- **אף אחת עדיין לא סומנה כ־implemented או verified.**

השורה האחרונה מכוונת. בקובץ הזה `implemented` אומר שהיכולת עומדת בקריטריוני הקבלה שלה, ו־`verified` דורש גם בדיקות שעוברות בכל פלטפורמה שהיא רלוונטית לה ([ENGINEERING_RULES.md](https://github.com/adramelech/MyXterm/blob/main/docs/ENGINEERING_RULES.md)). רוב מה שהפוסטים האלה הראו אמיתי וניתן לשימוש, ועדיין חלקי לפי המדד הזה. לא מפורסם אחוז התקדמות מעבר לספירות האלה.

## הדרך ל־1.0

[מפת הדרכים](https://github.com/adramelech/MyXterm/blob/main/ROADMAP.md) מגדירה את ההיקף של 1.0 בשורה אחת. הוא כולל מסוף GPU מהיר ו־shells מקומיים, SSH עם jump hosts, agent ו־MFA, בטיחות זהות ה־host, ו־SFTP עם העברות מאומתות. אחר כך tunnels, קונסולות טוריות, 10,000 sessions עם ייבוא מ־MobaXterm, מ־PuTTY ומ־OpenSSH, workspaces, logging, הדגשה, לוח פקודות ובדיקות עדכון חתומות, ב־macOS, ב־Windows וב־Linux. Telnet ו־mosh יבואו אחר כך, אחריהם RDP מובנה, VNC, X11 ו־FTP/FTPS באפליקציה, ובהמשך ארגז כלי רשת ויכולות ארגוניות כמו קובץ policy ו־CLI לאוטומציה. מפת הדרכים לא מבטיחה תאריכים, וכל הרמות חינמיות.

הפערים שהפוסטים הקודמים הזכירו, כמו פיצולים מקוננים, קובצי כללים לצביעת פלט, כניסה דרך מנהל סיסמאות, session של FTP באפליקציה, logging של shells ב־Windows וחתימת קוד, נכללים כולם באבני הדרך האלה.

## איך לעזור

MyXterm הוא Apache-2.0 ונשאר חינמי: ללא מהדורה בתשלום, ללא חשבונות, ללא טלמטריה. [מדריך התרומה](https://github.com/adramelech/MyXterm/blob/main/CONTRIBUTING.md) אומר מה עוזר הכי הרבה בשלב הזה:

1. **דיווחי באגים ותהליכי עבודה אמיתיים.** האופן שבו אתם עובדים בפועל עם 50 לשוניות וכמה אלפי hosts שווה יותר מבקשת יכולת. השתמשו ב־[GitHub Issues](https://github.com/adramelech/MyXterm/issues) או ב־[Discussions](https://github.com/adramelech/MyXterm/discussions).
2. **בדיקות ב־Windows וב־Linux.** רוב השורות "לא נבדק" בפוסטים האלה נוגעות לשתי המערכות האלה. הרצה של גרסת תצוגה מקדימה על מכונה נקייה, עם תיעוד, סוגרת פערים אמיתיים.
3. **קריאת מסמכי העיצוב** ב־`docs/` והצבעה על מה שגוי.
4. **קוד**, עם sign-off לפי [Developer Certificate of Origin](https://developercertificate.org/), ב־pull request בסגנון conventional-commit עם CI ירוק בשלוש המערכות.

שני כללים חשובים בכל תרומה. לעולם אל תכללו שמות host, כתובות, פרטי הזדהות או פלט של לקוחות אמיתיים: השתמשו בנתונים סינתטיים, כמו בכל צילום מסך בפוסטים האלה. ואל תטענו לתוצאה של בדיקה, פלטפורמה או benchmark שלא הרצתם. לבנייה עצמית של MyXterm, ראו את [מדריך הבנייה](https://github.com/adramelech/MyXterm/blob/main/docs/BUILD_GUIDE.md). בעיות אבטחה מדווחות דרך [מדיניות האבטחה](https://github.com/adramelech/MyXterm/blob/main/SECURITY.md), לא ב־issue ציבורי.

תודה על הקריאה. החדשות ממשיכות ב־[Atom feed](/news.xml), ויומן הפיתוח המלא נמצא ב[עמוד החדשות](/news).
