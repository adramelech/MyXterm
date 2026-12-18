---
title: תפריט לשוניות, קישורים במסוף, ZMODEM ורישום לכל session
slug: tab-menu-terminal-links-and-zmodem
publish: 2026-12-01
kind: announcement
summary: תפריט לשוניות עם Disconnect, קישורים במסוף שמציגים את הכתובת האמיתית שלהם, ZMODEM, רישום לכל session, סיסמאות SSH זכורות ותיקון ל־known_hosts.
source: c2866611fc79
---

כל זה נחת ב־main ב־1 בדצמבר 2026. יכולות חדשות הן פרוסות ראשונות ומסומנות כחלקיות. הכול נמצא ב[גרסת התצוגה המקדימה f1fe4e2 מ־1 בדצמבר](https://github.com/adramelech/MyXterm/releases/tag/preview-f1fe4e2).

## נוסף

### תפריט בכל לשונית

קליק ימני על לשונית, או Shift+F10 עליה ([#57](https://github.com/adramelech/MyXterm/pull/57)):

- **Duplicate**, **Rename** (⌘⇧R ב־macOS, Ctrl+Shift+F2 בשאר המערכות), **Edit session**, **Open Files**, **Split right**, **Copy SSH command**.
- **Disconnect** מסיים את החיבור אבל משאיר את הלשונית ואת הפלט שלה. רק R או הכפתור Reconnect מתחברים שוב.
- **Close other tabs**, או אלה שמשמאל או מימין. hosts של PROD תמיד מוזכרים בשמם.
- גררו לשוניות כדי לסדר אותן מחדש, או השתמשו ב־Move tab left וב־Move tab right.

### קישורים במסוף וסימוני פקודות

קישורי OSC 8 (`ls --hyperlink`, `gcc`, `git`) מציגים את הכתובת האמיתית שלהם לפני שמשהו נפתח ([#53](https://github.com/adramelech/MyXterm/pull/53)). קישורי web נפתחים עם ⌘-click או Ctrl-click; קישורי ssh, mailto ו־rdp שואלים קודם; קישורי javascript ו־data אף פעם לא נפתחים. עם סימוני OSC 133 מה־shell מקבלים קפיצות בין prompts, סימון על פקודות שנכשלו, ו־**Copy last command output** ([הגדרת ה־shell](https://github.com/adramelech/MyXterm/blob/main/docs/user/LINKS_AND_PROMPTS.md)).

### רישום, ZMODEM וסיסמאות

- בעורך ה־sessions יש לשונית **Logging**: רישום אוטומטי או אף פעם, תיקייה, שם קובץ עם תצוגה מקדימה חיה, הוספה לקובץ קיים או קובץ חדש, טקסט רגיל או בייטים גולמיים, חותמות זמן. קלט שהוקלד אף פעם לא נרשם. **Edit → Save output to file** או **as HTML** שומר את ה־scrollback ([#58](https://github.com/adramelech/MyXterm/pull/58)).
- הריצו `sz` או `rz` בשרת, בסוויץ' או בקונסולה טורית, והחלונית מציעה לקבל או לשלוח קבצים דרך המסוף עצמו ([#60](https://github.com/adramelech/MyXterm/pull/60)). קבצים שהתקבלו אף פעם לא מחליפים קיימים.
- עם ה־ssh של המערכת, שהוא ברירת המחדל, ב־macOS וב־Linux, שאלת סיסמה מציגה כרטיס עם **Remember this password**, שלעולם לא מסומן כברירת מחדל ([#25](https://github.com/adramelech/MyXterm/pull/25)). כמו ב־MobaXterm, ה־session השמור מתחבר אחר כך מעצמו, אבל רק ל־host שכבר נמצא ב־known_hosts.

### X11 והאתר

- X11 משתמש ב־XQuartz שרץ מיד אחרי ההתקנה שלו, בלי להתנתק, ומציע **Start XQuartz**. הערות החלונית כבר לא מכסות את המסוף ([#62](https://github.com/adramelech/MyXterm/pull/62)).
- באתר יש [Articles](/articles/), מדריכים תחת [Docs](/docs/guides/), ועמוד [Compare](/alternatives) עם 12 כלים, בהם mRemoteNG, Remmina, WindTerm ו־electerm ([#64](https://github.com/adramelech/MyXterm/pull/64), [#68](https://github.com/adramelech/MyXterm/pull/68)). השם הנגיש של תפריט השפות מכיל עכשיו את הטקסט הגלוי שלו, שעליו Lighthouse התריע ([#65](https://github.com/adramelech/MyXterm/pull/65)).

## תוקן

- **Windows: חיבור שנפתח בזמן ש־MyXterm שמר את known_hosts יכול היה להיכשל.** הכותבים נועלים עכשיו קובץ נפרד ומחליפים known_hosts חדש בפעולה אחת, ו־known_hosts שאי אפשר לקרוא עוצר את החיבור במקום להיחשב "אין hosts מוכרים" ([#67](https://github.com/adramelech/MyXterm/pull/67)). נמצא על ידי Windows CI.
- עורך ה־sessions גולל שוב, שדות טקסט מקבלים קליק בכל מקום בתיבה שלהם, ו־"Edit selected session" בפלטה עובד ([#57](https://github.com/adramelech/MyXterm/pull/57)).
- פלט שנשמר אף פעם לא מכיל את סימוני הפקודות הנסתרים ([03be1dc](https://github.com/adramelech/MyXterm/commit/03be1dc)).

## עוד לא נבדק

נראה על המסך ב־macOS: קישורים במסוף, תפריט הלשוניות, Rename ו־Disconnect ממנו, וסגירת לשוניות משמאל או מימין. עוד לא נראה על המסך: גרירת לשוניות, ⌘⇧R, לשונית Logging, Save output, פס ההערות של X11, כרטיס ZMODEM וכרטיס זכירת הסיסמה. לא נבדק: שולחנות עבודה של Windows ו־Linux, ZMODEM מעל Telnet אמיתי, Disconnect מול host אמיתי, וסיסמאות זכורות עם ה־ssh של Windows (ללא שינוי, הוא עדיין שואל במסוף).

ניסיתם? ספרו לנו מה עבד ב־[issue](https://github.com/adramelech/MyXterm/issues).
