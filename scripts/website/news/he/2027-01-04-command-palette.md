---
title: תיבה אחת ל־hosts ולפקודות
slug: command-palette
publish: 2027-01-04
summary: לוח הפקודות ב־Cmd+K / Ctrl+Shift+K: לשוניות פתוחות, hosts אחרונים, כל פקודה, ו־user@host להתחברות, בלי לבחור מראש את production לעולם.
image: assets/crops/palette-detail.png
image_alt: לוח הפקודות עם תוצאות חיפוש web-eu והרמז Connect to PROD.
image_full: assets/shots1120/palette-dark.png
image_caption: לוח הפקודות עם חיפוש "web-eu". נתוני הדגמה סינתטיים.
source: dd9665aefb00
---

אם אתם לומדים קיצור אחד ב־MyXterm, שיהיה ⌘K ב־macOS או Ctrl+Shift+K ב־Windows וב־Linux. הוא פותח תיבה אחת שמוצאת hosts ופקודות ויכולה להתחבר ליעד שמקלידים.

## איך הגענו לזה

לוח הפקודות נוסף ב־27 בנובמבר 2026 כרשימת fuzzy על כל פקודה וכל host שמור או מ־`~/.ssh/config` ([3a08ab2](https://github.com/adramelech/MyXterm/commit/3a08ab2)). מההתחלה, התפריט הראשי ולוח הפקודות נבנים מרשימת פקודות אחת, ובדיקת יחידה מוודאת שמזהי הפקודות ייחודיים ושאף קיצור ⌘ לא דולף ל־Windows או ל־Linux.

ב־28 בנובמבר היא הפכה גם לתיבה היחידה להתחברות ([e1a3236](https://github.com/adramelech/MyXterm/commit/e1a3236)). שדה ה־quick-connect הנפרד הוסר, ובדיקה מוודאת שלוח הפקודות מתחבר לכל מה ששדה הישן התחבר אליו: `user@host`, ‏`ssh -p 2222 user@host`, כתובות `ssh://` ו־`ssh host`. ⌘Enter על יעד שהוקלד שומר אותו קודם כ־session. יעד שלא ניתן לפענח אומר ברשימה למה. ⌘O ו־⌘⇧P עדיין פותחים את אותה תיבה.

## מה תיבה ריקה מציגה

שאילתה ריקה לא שופכת את כל המלאי ([326babf](https://github.com/adramelech/MyXterm/commit/326babf)). היא מציגה, בסדר הזה:

1. לשוניות פתוחות, החדשה ביותר קודם (עד חמש, בלי הנוכחית);
2. hosts אחרונים (עד חמישה, או המועדפים שלכם כשעוד אין היסטוריה);
3. שש פקודות נפוצות.

שורה של host פתוח אומרת "open" ועוברת ללשונית שלו במקום לפתוח חיבור שני.

## כללי production

שום דבר לא נבחר כשהתיבה נפתחת, אם השורה הראשונה הייתה host שמור. Enter מיד אחרי ⌘K לעולם לא יכול לחבר אתכם לשום מקום ([b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a)). לשונית, פקודה או `user@host` שהוקלד, במקום הראשון, יכולים להיבחר מראש, כי אף אחד מהם לא פותח session production שמור בהפתעה. כשהשורה המסומנת היא host של production, ה־footer אומר **↩ Connect to PROD** באדום.

פקודות שאינן יכולות לפעול בהקשר הנוכחי מוסתרות במקום להיכשל. "Reconnect this tab", למשל, מוסתרת במקום שאין בו מה לחבר מחדש. קיצורים מוצגים כ־keycaps, וה־footer סופר את ההתאמות ("N of M").

באג אחד תוקן בדרך: לוח הפקודות יכול היה להישאר על המסך בלי פוקוס מקלדת אחרי שלשונית נפתחה מאחוריו. עכשיו הוא נסגר כראוי.

## מצב

נכון ל־28 בנובמבר 2026, תיבת הפקודות המלאה ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml) (APP-004) עדיין מסומנת planned; רשימת הקבלה שלה הולכת רחוק יותר ממה שמתואר כאן. מה שהפוסט הזה מתאר נמצא באפליקציה כבר היום.
