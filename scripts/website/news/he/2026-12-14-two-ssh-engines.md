---
title: שני מנועי SSH וכרטיס ה־host key
slug: two-ssh-engines
publish: 2026-12-14
summary: MyXterm יכול להריץ את OpenSSH של המערכת או את המנוע המובנה שלו. איך בוחרים, מה המנוע המובנה בודק, ואיך ההתחברות עובדת בתוך החלונית.
image: assets/crops/editor-detail.png
image_alt: עורך ה־session כשנבחר PROD, עם שדות SSH ותצוגה מקדימה של הפקודה.
image_full: assets/shots1120/editor-dark.png
image_caption: עורך ה־session. נתוני הדגמה סינתטיים.
source: 68fc2108ac34
---

ל־MyXterm יש שתי דרכים ליצור חיבור SSH, ובוחרים אחת לכל session. שתיהן נוספו ב־27 בנובמבר 2026.

## System OpenSSH

כברירת מחדל ב־macOS וב־Linux, לשונית SSH מריצה את ה־`ssh` שלכם. ‏`~/.ssh/config`, ה־agent וה־known_hosts עובדים בדיוק כמו בכל מסוף אחר. MyXterm מפעיל אותו עם control socket, כך שחלוניות מפוצלות, לשוניות משוכפלות ופאנל Files משתמשים באותו חיבור, ומתחברים פעם אחת.

## המנוע המובנה

המנוע השני הוא של MyXterm עצמו, ובנוי על ספריית ה־Rust בשם russh ([0201703](https://github.com/adramelech/MyXterm/commit/0201703)). הסיבות לבחירה הזו מפורטות ב־[ADR-0004](https://github.com/adramelech/MyXterm/blob/main/docs/architecture/adr/ADR-0004-native-ssh-russh.md). מפעילים אותו בתיבת הסימון "Built-in SSH engine" תחת Advanced SSH בעורך ה־session ([c206ae0](https://github.com/adramelech/MyXterm/commit/c206ae0)). הוא ברירת המחדל ב־Windows, שבו ה־OpenSSH המצורף לא יכול לשתף חיבור אחד בין חלוניות.

מה הוא עושה:

- **בדיקות known_hosts בכל hop** בשרשרת jump: רשומות רגילות ומגובבות (hashed), ‏`[host]:port`, ‏wildcards ו־`@revoked`. מפתח ששונה, שבוטל או שאי אפשר לקרוא עוצר את החיבור לגמרי. שני ה־fingerprints מוצגים, הכפתור היחיד הוא Disconnect, ושום דבר לא נשלח לשרת הזה.
- **auth broker** שמנסה את ה־agent, אחר כך קובצי מפתח, אחר כך סיסמה, ואחר כך keyboard-interactive, רק בשיטות שהשרת מציע. כל בקשה נשאלת פעם אחת לכל hop, וסיסמה שגויה לעולם לא נשלחת שוב מעצמה.
- **Jump hosts** (שרשראות ProxyJump), ‏PTY shell עם שינוי גודל, ‏exec, ‏SFTP ו־local forwards.

אפשרויות שהוא עדיין לא תומך בהן (X11, ‏agent forwarding ופקודה מרוחקת) נדחות בעורך במקום להתעלם מהן בשקט.

## התחברות בתוך החלונית

עם המנוע המובנה, כל שאלה מופיעה ככרטיס בתוך החלונית ששאלה אותה, ולעולם לא בחלון נפרד ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5), [c767083](https://github.com/adramelech/MyXterm/commit/c767083)). החלונית מציגה את ההתקדמות: connecting, ‏verifying host key, ‏signing in, ‏opening shell.

כרטיס ה־host key מציג את ה־fingerprint ואת ה־hop שאליו הוא שייך, עם Trust and save, ‏Trust once ו־Cancel. ב־session של production אין לו ברירת מחדל על Enter. כרטיסי סיסמה ו־passphrase משתמשים בשדה מוסתר שנמחק אחרי השימוש. טקסט של keyboard-interactive מוצג במסגרת "from the server, not verified".

כרטיס בלשונית רקע ממתין שם ומוסיף תג ללשונית. הוא אף פעם לא לוקח פוקוס מהלשונית שבה אתם מקלידים. כל מה שהוקלד במסוף לפני שה־shell נפתח נזרק, ולא נשלח אחר כך.

## בדיקות

המנוע הגיע עם 22 בדיקות יחידה, 17 בדיקות מול שרת SSH בתוך התהליך ו־9 בדיקות מול שרתי בדיקה ב־Docker. ביניהן קובצי known_hosts שנקראו ונכתבו על ידי OpenSSH בשני הכיוונים. תוצאות מול שרתים ציבוריים יקבלו פוסט משלהן בהמשך.

נכון ל־28 בנובמבר 2026, המנוע המובנה מסומן partial ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (SSH-001, ‏SSH-013). חיבור מחדש אוטומטי ו־host keys מבוססי תעודות עדיין לא קיימים.
