---
title: משתמשים ראשונים מנסים את MyXterm. מה הם ביקשו
slug: first-user-feedback-and-plans
publish: 2026-12-02
kind: announcement
summary: RDP מובנה כברירת מחדל, העתקה בבחירה ואייקון ה־Mac תוקנו; שינוי סיסמאות ותוויות מותאמות בעבודה. בנוסף ממצאי בדיקת ה־RC ותוכנית.
source: 2c99e403bcc2
---

אנשים מחוץ לפרויקט התחילו להשתמש בגרסאות התצוגה המקדימה, והם כותבים לנו ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). שישה שרשורים הגיעו ב־1 וב־2 בדצמבר 2026. תודה. זה המצב ב־3 בדצמבר.

## מה הבודקים ביקשו

| בקשה | סטטוס |
|---|---|
| לפתוח sessions של RDP ב־Mac בלי האפליקציה של Microsoft ([#89](https://github.com/adramelech/MyXterm/discussions/89)) | **תוקן** ב־[#93](https://github.com/adramelech/MyXterm/pull/93) |
| העתקה בבחירה, כמו ב־PuTTY ([#90](https://github.com/adramelech/MyXterm/discussions/90)) | **תוקן** ב־[#95](https://github.com/adramelech/MyXterm/pull/95) |
| אייקון Dock ריק ב־macOS החדש ביותר ([#88](https://github.com/adramelech/MyXterm/discussions/88)) | **תוקן** ב־[#96](https://github.com/adramelech/MyXterm/pull/96) |
| לשנות או לשכוח סיסמה שמורה ([#87](https://github.com/adramelech/MyXterm/discussions/87)) | בעבודה |
| תוויות סביבה משלכם לצד PROD ([#86](https://github.com/adramelech/MyXterm/discussions/86)) | בעבודה |
| תוסף Git ([#66](https://github.com/adramelech/MyXterm/discussions/66)) | יגיע עם מערכת התוספים, בהמשך |

אנחנו כותבים "תוקן" רק כשה־pull request מוזג.

**RDP.** אחד הבודקים קיבל הנחיה להתקין את Windows App, למרות ש־MyXterm יש לשונית RDP משלו. עכשיו sessions של RDP נפתחים בלשונית הזו כברירת מחדל. **Settings → Remote desktop → RDP client** מחליף בין Built-in ל־System app, ולכל session יש בחירת **Open in** משלו. שתי מגבלות נשארות: session שעובר דרך SSH tunnel עדיין צריך את אפליקציית המערכת, ו־VNC עדיין נפתח בצופה של המערכת.

**העתקה בבחירה** היא הגדרה, כבויה כברירת מחדל, עם הדבקה אופציונלית בכפתור עכבר; הדבקה ל־PROD עדיין שואלת קודם. **אייקון ה־Mac** נושא עכשיו את הפורמט שגרסאות macOS חדשות יותר מצפות לו; לא ראינו את האייקון הריק ב־macOS 26 שלנו, ולכן מי שדיווח יאשר את התיקון. שלושת התיקונים ייכנסו לגרסת התצוגה המקדימה הבאה.

**בעבודה.** **Change password** ו־**Forget password** מגיעים לעורך ה־sessions ולחלון Credentials. תוויות מותאמות (DEV, QA, שם לקוח) יקבלו צבע ודגל אופציונלי "דמוי production". עד שיהיו תוספים, `git`, `lazygit` ו־`tig` עובדים בכל לשונית.

## מה מצאה הרצת הבדיקה של ה־release candidate

גרסת ה־release candidate הראשונה עברה בדיקות ידניות עצמאיות ב־macOS, ב־Windows וב־Linux. היא מצאה בעיות אמיתיות, ו־RC1 לא ייצא איתן:

- ב־macOS, שמירת פרטי הזדהות יכלה להקפיא את האפליקציה. **תוקן** ב־[#99](https://github.com/adramelech/MyXterm/pull/99).
- **Remember password** לא תמיד עבד. בעבודה.
- נתיב הדבקה אחד ל־session של PROD עקף את הגנת ההדבקה. בעבודה.
- חבילות Linux ניידות קרסו בעלייה. **תוקן** ב־[#107](https://github.com/adramelech/MyXterm/pull/107).
- לשונית RDP לא תמיד התרעננה אחרי שינוי גודל. בעבודה.
- אי אפשר היה להשתמש בחלונות הדו־שיח של PROD במלואם מהמקלדת. **תוקן** ב־[#104](https://github.com/adramelech/MyXterm/pull/104).

## הורדות Mac חתומות: בעבודה

ל־MyXterm יש עכשיו חשבון Apple Developer ותעודת Developer ID. חתימה ו־notarization ב־CI מוזגו ([#98](https://github.com/adramelech/MyXterm/pull/98)), אבל עדיין לא נבדק build חתום. החל מה־build הבא, הורדות ה־Mac יהיו חתומות עם Developer ID ומאושרות (notarized) על ידי Apple, כך שייפתחו בלי האזהרה "damaged" או "unidentified developer". לא נשתמש ב־Mac App Store: ה־sandbox שלו חוסם shells, ssh-agent, פורטים טוריים ו־`~/.ssh`. אנחנו מתכננים במקום זאת Homebrew.

## מה הלאה ומתי

כל זה **מתוכנן**. התאריכים גסים, והם עשויים להשתנות.

| מתי (בערך) | מה |
|---|---|
| דצמבר 2026 | **RC1**, אחרי שאר התיקונים שלמעלה. |
| דצמבר 2026 או ינואר 2027 | **RC2**, לבדיקת התראות עדכון חתומות בתוך האפליקציה. מפתחות החתימה על העדכונים של הבעלים מובנים עכשיו ([#94](https://github.com/adramelech/MyXterm/pull/94)), כך ש־RC1 יכול לקבל הודעה ש־RC2 קיים. |
| רבעון 1 של 2027 | Microsoft Store; Homebrew ל־macOS. |
| 2027 | מערכת התוספים (ו־Git איתה), מסך כספת, VNC מובנה. |

ה[roadmap](/roadmap) מכיל את אותה תוכנית.

## ספרו לנו מה חסר

ניסיתם גרסת תצוגה מקדימה? ספרו לנו מה נשבר או מה חסר ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). אנא טשטשו שמות host וכתובות בצילומי מסך.
