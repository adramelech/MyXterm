---
title: X11 forwarding, לשונית SSH keys, והורדות שמתחילות במערכת נקייה
slug: x11-forwarding-and-ssh-keys
publish: 2026-11-30
kind: announcement
summary: X11 forwarding בשני מנועי ה־SSH, לשונית SSH keys שמייצרת ומפיצה מפתחות, גרסת תצוגה מקדימה אחרי כל merge, ותיקוני הורדה ל־Windows ול־macOS.
source: a97b0713b782
---

כל זה נחת ב־main ב־30 בנובמבר 2026. יכולות חדשות הן פרוסות ראשונות ומסומנות כחלקיות. X11 forwarding, לשונית SSH keys ותיקוני ה־SFTP ייכנסו לגרסת התצוגה המקדימה הבאה; שאר התיקונים כבר נמצאים ב[גרסת התצוגה המקדימה](/download) מ־30 בנובמבר.

## נוסף

### X11 forwarding

בהגדרות Advanced של session יש **X11 forwarding** ומתחתיו **Trusted X11** ([#50](https://github.com/adramelech/MyXterm/pull/50)).

- ברירת המחדל היא untrusted: תוכניות X מרוחקות מוגבלות על ידי הרחבת X SECURITY, ואף פעם לא הופכות בשקט ל־trusted.
- שני מנועי ה־SSH תומכים בזה. המנוע המובנה בודק cookie אקראי בכל חיבור X לפני שמשהו מגיע לשרת ה־X שלכם.
- MyXterm מוצא את שרת ה־X שלכם (XQuartz, Xorg, XWayland, WSLg, VcXsrv, X410). בלעדיו החלונית מסבירה למה.
- הפיכת session של PROD ל־trusted מצריכה Save שני.

נבדק ידנית מ־macOS עם XQuartz לשרת Ubuntu, וב־CI עם שני המנועים מול שרת OpenSSH אמיתי ו־Xvfb. [פרטים](https://github.com/adramelech/MyXterm/blob/main/docs/user/X11_FORWARDING.md).

### מפתחות SSH ו־known hosts

**Tools → SSH keys and known hosts** ([#51](https://github.com/adramelech/MyXterm/pull/51)):

- **Keys** ב־`~/.ssh` עם סוג, fingerprints, תוקף תעודה ובעיות, כמו `.pub` שלא תואם למפתח הפרטי שלו. המפתח הפרטי אף פעם לא מוצג ולא מועתק.
- **Generate** מייצר מפתחות Ed25519, ECDSA או RSA. קבצים קיימים אף פעם לא נדרסים.
- **Agent**: המפתחות שה־ssh-agent או Pageant מחזיקים.
- **Known hosts**: סינון והסרה של רשומות. מאשרים בהקלדת סוף ה־fingerprint; כל שאר השורות נשארות כפי שהיו.
- **Deploy…** מוסיף מפתח ציבורי ל־`authorized_keys` של host דרך לשונית SSH פתוחה, בלי כניסה שנייה ([#52](https://github.com/adramelech/MyXterm/pull/52)). הכרטיס מציג קודם את החשבון ואת ה־host key; הקובץ אף פעם לא נכתב מחדש. רק בלשוניות של המנוע המובנה.

### builds והפרויקט

- כל merge ל־main מפרסם עכשיו גרסת תצוגה מקדימה לא חתומה, רק כשכל שמונה החבילות עוברות את הבדיקות שלהן ([#56](https://github.com/adramelech/MyXterm/pull/56)). מנגנון העדכון של האפליקציה אף פעם לא מציע גרסאות תצוגה מקדימה.
- השם MyXterm שמור ב־Microsoft Store וחבילת ה־Store נבנית ([#44](https://github.com/adramelech/MyXterm/pull/44), [#45](https://github.com/adramelech/MyXterm/pull/45)). היא עדיין לא הוגשה.
- מחקר משתמשים הוסיף 10 פריטים לרשימת היכולות ([#47](https://github.com/adramelech/MyXterm/pull/47)), ועמודי המסמכים רועננו ([#49](https://github.com/adramelech/MyXterm/pull/49)).

## תוקן

- **ההורדות ל־Windows לא עלו ב־Windows נקי** ("VCRUNTIME140.dll was not found"). סביבת הריצה של C סטטית שוב, וה־build בודק זאת ([#48](https://github.com/adramelech/MyXterm/pull/48)). נבדק ב־Windows Server 2022 עם `--self-check`.
- **ההורדות ל־macOS דווחו כ"damaged".** כל האפליקציה חתומה עכשיו ad hoc, כך ש־macOS מציג את ההודעה הרגילה "can't be verified" במקום זאת ([#54](https://github.com/adramelech/MyXterm/pull/54)).
- **הכתבה והקלדה סינתטית בלשוניות RDP** הגיעו לקונסולות של Windows כמה אותיות תועות. נבדק חי מול Windows Server 2022 ([#46](https://github.com/adramelech/MyXterm/pull/46)).
- **SFTP בקווים איטיים** כבר לא נכשל עם "Timeout" באמצע העברה, ו־Cancel עובד בקו תקוע. העלאות ב־50 ms מדומים עלו מ־6.4 ל־22.3 MiB/s ([#55](https://github.com/adramelech/MyXterm/pull/55)).
- מנוע ה־SSH המובנה דוחה channels שהשרת פותח אלא אם MyXterm ביקש אותם ([#50](https://github.com/adramelech/MyXterm/pull/50)).
- שורת ".." בחלונית Files, העמודות המיושרות וטקסט דף ההתחלה שעובר שורה הגיעו להורדה רק בגרסת התצוגה המקדימה מ־30 בנובמבר ([80e4ddb](https://github.com/adramelech/MyXterm/commit/80e4ddb), [ef9d779](https://github.com/adramelech/MyXterm/commit/ef9d779)).
- בדיקת CI לא יציבה ([#59](https://github.com/adramelech/MyXterm/pull/59)).

**בסקירה:** קישורים במסוף, תפריט לשוניות, הגדרות רישום (logging), ZMODEM וסיסמאות זכורות.

## עוד לא נבדק

שולחנות עבודה של Windows 10 ו־11 (רק Windows Server), וחבילות ה־Linux ידנית. SFTP בקו WAN אמיתי או מ־Windows. X11 מלקוחות Windows או Linux. לשונית SSH keys ב־Windows ועל המסך. Deploy מול התקני רשת. ההודעה של macOS על המסך. הסמכת Microsoft Store.

ניסיתם? ספרו לנו מה עבד ב־[issue](https://github.com/adramelech/MyXterm/issues).
