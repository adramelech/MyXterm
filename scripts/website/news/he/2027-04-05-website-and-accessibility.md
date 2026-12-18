---
title: האתר, ונגישות באפליקציה ובאתר
slug: website-and-accessibility
publish: 2027-04-05
summary: איך myxterm.org בנוי (סטטי, CSP מחמיר, Google Analytics עם אפשרות ביטול) ומה MyXterm עושה היום עבור משתמשי מקלדת וניגודיות, כולל מה שעדיין לא נעשה.
image: assets/crops/hosts-theme-high-contrast.png
image_alt: כרטיסי host בערכת הנושא High contrast עם תגי סביבה.
image_full: assets/shots1120/hosts-high-contrast.png
image_caption: כרטיסי host בערכת הנושא High contrast. נתוני הדגמה סינתטיים.
source: e8a93d3157e4
---

האתר עלה ב־28 בנובמבר 2026 ([b10c857](https://github.com/adramelech/MyXterm/commit/b10c857)). הוא פועל לפי אותם כללים כמו האפליקציה: שום דבר לא מוסתר, ואין טענות שאינן במאגר.

## איך האתר בנוי

האתר הוא HTML ו־CSS פשוטים, מוגש על ידי Cloudflare Pages, עם כמה סקריפטים קטנים משלנו: אחד ממלא את כפתורי ההורדה מה־GitHub Releases API, אחד פותח צילומי מסך בצופה, ואחד טוען את Google Analytics. אין גופני רשת ואין frameworks. Google Tag Manager ו־Google Analytics סופרים ביקורים בכל עמוד, עם עוגיות, אלא אם בוחרים לבטל ב[עמוד הפרטיות](/privacy#analytics) או שהדפדפן שולח Global Privacy Control; תכונות הפרסום כבויות. הבקשה היחידה האחרת לאתר אחר היא רשימת ה־releases מ־`api.github.com` בעמודי Download ו־Releases. כותרות התגובה קובעות Content Security Policy מחמיר (`default-src 'none'`; סקריפטים, סגנונות ותמונות מהאתר הזה בתוספת סקריפטי התג והאנליטיקה של Google, וללא סקריפטים inline). עמוד הפרטיות אומר בדיוק את זה.

כמה כללים שומרים על הכנות ([680e9db](https://github.com/adramelech/MyXterm/commit/680e9db)):

- משפט אחד מתאר את מצב ה־release בכל מקום. ב־28 בנובמבר זה היה "אין עדיין release חתום"; מאז 3 בדצמבר הוא מזכיר את ה־release candidate הראשון ואומר אילו builds חתומים. גרסאות תצוגה מקדימה מסומנות כ־builds לבדיקה, אף פעם לא כהורדות של release.
- טבלאות היכולות נלקחות מ־`docs/features.toml`, וה־changelog מ־`CHANGELOG.md`.
- בעמודים יש שורת "עודכן לאחרונה" עם תאריך.
- יומן הפיתוח נוצר מהיסטוריית git, עם קישור לכל commit.

## נגישות באתר

העיצוב מחדש ב־28 בנובמבר ([64b9ce2](https://github.com/adramelech/MyXterm/commit/64b9ce2)) הפך את צילומי המסך לקריאים. חלונות מלאים מוצגים ביחס 1:1 וחיתוכי פרטים בגודל טבעי, וכל תמונה נפתחת בצופה שאפשר להפעיל במקלדת. בלי JavaScript זה עדיין קישור רגיל לקובץ ה־PNG. טקסט הגוף הוא 17 px עם שורות של כ־68 תווים. יש קישור דילוג, ערכת הנושא הבהירה תואמת לכהה, תפריט הנייד הוא רכיב disclosure מקורי, ושום דבר לא גולל הצידה ברוחב 375 px. לקישורים בכותרת התחתונה יש מטרות של 24 px, ודברים שאי אפשר להשתמש בהם הם טקסט רגיל ולא כפתורים מזויפים.

## נגישות באפליקציה

- **מקלדת קודם.** מאז 27 בנובמבר, Tab ו־Shift+Tab עוברים בין כפתורים, לשוניות, כרטיסי host ושורות תפריט, עם טבעת פוקוס גלויה, ו־Enter או Space מפעילים את הפקד שבפוקוס ([32aad5e](https://github.com/adramelech/MyXterm/commit/32aad5e)). בשדות טקסט הטבעת מוצגת רק כשהפוקוס הגיע מהמקלדת, כך שלחיצה לא משאירה טבעת תועה.
- **ניגודיות נבדקת.** כל ערכת נושא נבדקת בבדיקה: 4.5:1 לטקסט, 7:1 ב־High contrast, ו־3:1 לגבולות של פקדים ([0e22e30](https://github.com/adramelech/MyXterm/commit/0e22e30)). מאז 28 בנובמבר הבדיקה מכסה גם שורות בהובר ושורות נבחרות ([e29c7ae](https://github.com/adramelech/MyXterm/commit/e29c7ae)).
- **רצפת גודל טקסט.** טקסט בגודל 10 px נעלם: תגים וקיקאפים הם לפחות 11 px (12 px ב־Windows), ורמזים וכיתובים 12 px ([ea245c4](https://github.com/adramelech/MyXterm/commit/ea245c4)).
- **מילים, לא רק צבע.** PROD, Telnet "not encrypted", LOG FAILED ו־"Connect to PROD" כתובים במפורש, כך שאין תלות ביכולת להבחין בין אדום לירוק.

## מה עוד לא נעשה

נכון ל־28 בנובמבר 2026, תמיכה בקורא מסך עבור פלט המסוף היא **מתוכננת** (TERM-013 ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml)) ולא נבדקה עם VoiceOver, NVDA או Orca. גם טיפול ב־reduced motion וצבעי ההדגשה המובחרים עדיין פתוחים. אם אתם נעזרים בטכנולוגיה מסייעת, דיווח על מה שנכשל אצלכם הוא אחת התרומות המועילות ביותר.
