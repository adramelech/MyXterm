---
title: בטיחות ב־production: לדעת על איזה host אתם נמצאים
slug: production-safety
publish: 2026-12-07
summary: איך MyXterm מסמן production: פסי זהות בכל חלונית, PROD במילים, רמזי ”Connect to PROD” ואישורים ש־Enter לבדו לא עובר.
image: assets/crops/hosts-detail.png
image_alt: דף Hosts של MyXterm: sessions שמורים ככרטיסים, בכל אחד המשתמש, הכתובת ותג PROD או STG.
image_full: assets/shots1120/hosts-dark.png
image_caption: כרטיסי hosts שמסומנים PROD ו־STG. נתוני הדגמה סינתטיים.
source: 877ee61b6e49
---

רוב התקלות במסוף אינן אקזוטיות. מישהו מקליד את הפקודה הנכונה בחלון הלא נכון. MyXterm רואה בשאלה ”על איזה host אני, והאם זה production?” שאלה שהממשק חייב לענות עליה בכל מקום, בלי להסתמך על צבע בלבד. רוב מה שמופיע כאן נכנס ב־27 וב־28 בנובמבר 2026.

## פס הזהות

בכל חלונית מסוף יש פס זהות שאי אפשר להסתיר. מאז 28 בנובמבר הוא מתחיל בלוחית סביבה מלאה (PROD, STG, LAB או התווית שלכם) ובפס הצבע שלה, ואחריהן ה־host וה־hops ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). מאז 3 בדצמבר אפשר להגדיר תוויות משלכם עם צבע, ותווית שסומנה production-like מקבלת את כל אמצעי ההגנה של PROD ([#105](https://github.com/adramelech/MyXterm/pull/105)). בלשונית מפוצלת לכל חלונית יש פס משלה. הלשונית עצמה מציגה את הסביבה החמורה ביותר מבין החלוניות שלה, כך שלשונית עם חלונית production אחת נראית כ־production.

ל־sessions של Telnet נשארת לוחית אזהרה שאומרת שהם לא מוצפנים.

## בחירה אינה חיבור

- בדף Hosts לחיצה אחת בוחרת כרטיס. לחיצה כפולה או Enter מתחברים ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)).
- בחירת host של production מציבה את הזהות שלו בשורת המצב עם הרמז **↩ Connect to PROD** באדום, במילים ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239)).
- לוח הפקודות בוחר מראש host שמור רק כשהסינון שלכם משאיר בדיוק אחד, ולעולם לא host של production. בתחתית שלו כתוב ”Connect to PROD” כש־Enter היה עושה זאת ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106)).

## אישורים ש־Enter לא עובר

ב־production לכרטיסי האישור אין ברירת מחדל ל־Enter, ולכן Enter רפלקסיבי לא עושה דבר. Tab מגיע לכל כפתור, ו־Enter לוחץ רק על הכפתור שנמצא בפוקוס ([#104](https://github.com/adramelech/MyXterm/pull/104)). ברוב הכרטיסים צריך גם לחיצה שנייה על הכפתור המסוכן. הכלל חל על:

- סגירת לשוניות או חלוניות עם sessions חיים ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5));
- החלפה, מחיקה ושינוי הרשאות בחלונית Files ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b));
- העתקה, העברה ומחיקה ב־Commander הדו־חלונית ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2));
- חיבור מחדש של חלונית production שנותקה: Enter לא עושה דבר, ו־R או Reconnect צריכים להילחץ פעמיים ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124));
- אמון ב־host key חדש ב־session של production ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5));
- פתיחת session של RDP או VNC שמסומן PROD ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9));
- הדבקה בחלונית production: כל הדבקה עם ירידת שורה שואלת קודם, כי ירידת שורה מריצה את הפקודה ([#102](https://github.com/adramelech/MyXterm/pull/102)).

כמה פעולות משאירות את production בחוץ כברירת מחדל. Multi-input (הקלדה בכל חלוניות הלשונית בבת אחת) מדלג על חלוניות PROD עד שתכללו אותן בלחיצה שנייה מכוונת ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). ה־tunnels לא בוחרים בשבילכם host נושא, ולעולם לא מתחילים אוטומטית דרך host של PROD ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)). ”Open all” על תיקייה שואל קודם כשהתיקייה מכילה session של production ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)).

כמה עריכות של session של production מציגות את השינויים המדויקים ודורשות Save שני: שינוי היעד שאליו הוא מתחבר (host, משתמש, פורט, jump host, מפתח או פרטי הזדהות), הפעלת agent forwarding או הורדת הסביבה שלו ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b)).

## איפה זה כתוב

הכללים באים מהסעיף על בטיחות ב־production במפרט ה־UI ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)), שכל יכולת חייבת לעמוד בו. נכון ל־28 בנובמבר 2026 עדיין אין קובץ מדיניות שיכול, למשל, לכפות רישום ביומן בחלוניות production. זה מתוכנן.
