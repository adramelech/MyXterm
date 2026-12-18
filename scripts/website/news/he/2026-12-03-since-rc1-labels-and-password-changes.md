---
title: מאז RC1: תוויות סביבה משלכם, שינוי סיסמאות ועוד תיקונים
slug: since-rc1-labels-and-password-changes
publish: 2026-12-03
kind: announcement
summary: תוויות סביבה מותאמות אישית, Change ו־Forget לסיסמאות שמורות, הגנת הדבקה מחמירה יותר ב־PROD ותיקוני RDP. כעת ב־builds של גרסת התצוגה המקדימה, וב־RC2 בהמשך.
source: e790c9a5a601
---

כל מה שמופיע כאן מוזג לענף הראשי ב־3 בדצמבר 2026, אחרי שה־build של [RC1](/news/release-candidate-1) נבנה. הוא נמצא ב־build האחרון של גרסת התצוגה המקדימה, [preview-1843de1](https://github.com/adramelech/MyXterm/releases/tag/preview-1843de1), ויהיה ב־RC2. RC2 בהכנה ועדיין לא פורסמה. שני פריטים התבקשו ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions); תודה.

## נוסף

- **תוויות סביבה משלכם** ([#105](https://github.com/adramelech/MyXterm/pull/105), התבקש ב־[#86](https://github.com/adramelech/MyXterm/discussions/86)). **Settings → Hosts → Environment labels** מוסיף תוויות כמו DEV, QA או שם של לקוח, כל אחת עם צבע ומתג **production-like**. תווית production-like מקבלת את כל אמצעי ההגנה של PROD: הגנת ההדבקה, ללא חיבור מחדש אוטומטי, פס ה־PROD. PROD עצמה נשארת מובנית. אם אי אפשר לקרוא את קובץ התוויות, כל תווית מותאמת נחשבת production-like עד שאפשר, וההודעה מציינת זאת.
- **שינוי ומחיקה של סיסמה שמורה** ([#101](https://github.com/adramelech/MyXterm/pull/101), התבקש ב־[#87](https://github.com/adramelech/MyXterm/discussions/87)). בעורך ה־session, תחת **Sign in with**: **Change password…** פותח שני שדות מוסתרים, ו־**Forget password** דורש שתי לחיצות ומוחק את הסיסמה מ־keychain של מערכת ההפעלה. חלון Credentials נותן ללחצנים שלו את אותם שמות.
- **Option as Meta** ב־macOS (מקש Option השמאלי, הימני או שניהם) ו־**Alt as Meta** ב־Windows וב־Linux, כבויים כברירת מחדל ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- **Move Tab Left** ו־**Move Tab Right** בתפריט Window של macOS ([#106](https://github.com/adramelech/MyXterm/pull/106)).

## תוקן

- **Remember this password אחרי שגיאת הקלדה.** אם סימנתם אותו, הקלדתם סיסמה שגויה ואז את הנכונה, שום דבר לא נשמר. הסימון נשאר כעת גם בניסיון השני ([#101](https://github.com/adramelech/MyXterm/pull/101)).
- **הגנת ההדבקה ב־PROD.** פקודה אחת שמסתיימת בירידת שורה נשלחה ישר ל־session של PROD והורצה שם. עכשיו PROD שואלת לפני כל הדבקה עם ירידת שורה, מכל סוג שהוא ([#102](https://github.com/adramelech/MyXterm/pull/102)).
- **RDP אחרי שינוי גודל.** שולחן עבודה של xrdp עלול היה להישאר שחור אחרי שינוי גודל הלשונית ([#97](https://github.com/adramelech/MyXterm/pull/97)).
- **קבצים גדולים דרך לוח ההעתקה של RDP.** קובץ של 16 MB לא הגיע לעולם, ולא הופיעה שגיאה. קבצים גדולים מגיעים כעת, הלשונית מציגה התקדמות, וכשל מציין את שם הקובץ ואת הסיבה ([#103](https://github.com/adramelech/MyXterm/pull/103)).
- **שמות משתמש ב־RDP עם רווחים** או עם אותיות שאינן לטיניות, כמו חשבון Windows בשם "John Smith", נדחו ([#117](https://github.com/adramelech/MyXterm/pull/117)).
- **Shift+F10** מגיע כעת לתוכנית שרצה במסוף; **Cmd-click** על כתובת אינטרנט רגילה שואל לפני הפתיחה; סינון עד host שמור אחד פותח אותו ב־**Enter**, אלא אם הוא PROD; סגירת shell מקומי סרק כבר לא מבקשת אישור ([#106](https://github.com/adramelech/MyXterm/pull/106)).
- חלון About מציג את סמל Trail החדש ([#110](https://github.com/adramelech/MyXterm/pull/110)).

## עדיין לא נבדק

אלה נבדקו רק בבדיקות אוטומטיות, לא באפליקציה רצה:

- דף ההגדרות של התוויות על המסך, בערכת נושא כהה, בהירה ובניגודיות גבוהה;
- Change ו־Forget, ורצף Remember אחרי שגיאת הקלדה, בכל אחד ממנועי ה־SSH;
- הגנת ההדבקה ב־session אמיתי של PROD, וב־Windows וב־Linux;
- העתקת קובץ גדול מול שרת Windows (תיקון שינוי הגודל של xrdp נבדק מול xrdp אמיתי ב־CI);
- Option as Meta על מקלדת אמיתית, ושמות משתמש ב־RDP עם רווחים בלקוח של Windows עצמה וב־Remmina.

ניסיתם את גרסת התצוגה המקדימה? ספרו לנו מה עובד ומה לא ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
