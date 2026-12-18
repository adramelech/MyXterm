---
title: חלוניות מפוצלות, multi-input ופס זהות אחד לכל חלונית
slug: split-panes-and-identity-strips
publish: 2026-12-28
summary: עד תשע חלוניות בלשונית על חיבור SSH אחד, הקלדה בכולן בבת אחת בלי לגעת בטעות ב־production, ופס בכל חלונית.
image: assets/crops/split-detail.png
image_alt: שתי חלוניות zsh מקומיות זו לצד זו, ולכל אחת פס זהות משלה.
image_full: assets/shots1120/terminal-split-dark.png
image_caption: שתי חלוניות בלשונית אחת, ולכל אחת פס זהות משלה. נתוני הדגמה סינתטיים.
source: 68c0f76f7f5e
---

חלוניות מפוצלות נוספו ל־MyXterm ב־27 בנובמבר 2026 ([05543fd](https://github.com/adramelech/MyXterm/commit/05543fd)), והדרך שבה כל חלונית מציגה את הזהות שלה שופרה ב־28 בנובמבר.

## פיצול

לשונית מחזיקה עד תשע חלוניות, מסודרות בעמודות, בשורות או ברשת (Change Split Layout עובר ביניהן).

| פעולה | macOS | Windows ו־Linux |
|---|---|---|
| Split right | ⌘D | Alt+Shift+= |
| Split down | ⌘⇧D | Alt+Shift+- |
| Next / previous pane | ⌘] / ⌘[ | מלוח הפקודות |
| Close the focused pane | ⌘W | Ctrl+Shift+W |

אפשר גם ללחוץ על חלונית כדי להעביר אליה פוקוס. בלשוניות SSH פיצול משתמש שוב בחיבור של הלשונית, כך שהחלונית החדשה פותחת shell בלי התחברות שנייה. זה נבדק מול VM במעבדה עם שלוש חלוניות.

סגירה של חלונית חיה אחת בתוך פיצול שואלת קודם, כמו סגירת לשונית עם sessions חיים.

## Multi-input

Multi-input (‏⌘⌥I ב־macOS, ‏Ctrl+Shift+I ב־Windows וב־Linux) מקליד בכל חלוניות הלשונית בבת אחת: מקשים, טקסט משיטת קלט והדבקות שאושרו. כל חלונית שמשתתפת מקבלת מסגרת ותג MULTI-INPUT, ופס קבוע אומר כמה חלוניות כלולות ומכיל כפתור Stop.

חלוניות production מוחרגות כברירת מחדל. מכלילים אותן בלחיצה שנייה מכוונת, וטבעת נפרדת מראה אילו חלוניות משתתפות, כך שאי אפשר לבלבל אותה עם פוקוס המקלדת ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). ל־multi-input יש עכשיו גם צבע משלו במקום הענבר של staging, כך ש"מקלידים בהרבה חלוניות" ו"זה staging" כבר לא נראים אותו דבר.

## פס אחד לכל חלונית

ב־28 בנובמבר פס הזהות של כל חלונית התחיל עם plate ורצועה של הסביבה שלה ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). לשונית יכולה להחזיק חלונית staging וחלונית production זו לצד זו. הלשונית מציגה את החמורה מביניהן, ושורת המצב עוקבת אחרי החלונית שבפוקוס. החלונית שבפוקוס מסומנת בקו הדגשה במקום במסגרת סביב כל החלונית ([f8488b5](https://github.com/adramelech/MyXterm/commit/f8488b5)). ה־Files dock וה־Commander לוקחים את הסביבה שלהם מהחלונית שלהם, לא מהלשונית ([01089ff](https://github.com/adramelech/MyXterm/commit/01089ff)).

תוך כדי הבדיקה צץ באג אמיתי: עם נתיב ארוך לתיקיית הבית, ה־fallback של control socket של OpenSSH בתיקייה הזמנית של macOS היה ארוך ממגבלת נתיב ה־socket של 104 בתים, וה־ssh נכשל עם "ControlPath too long". עכשיו MyXterm מנסה נתיבים מועמדים עד שאחד מתאים, כשב־`/tmp` עם בדיקת בעלות בסוף.

## עדיין לא נעשה

נכון ל־28 בנובמבר 2026, הפיצולים שטוחים: אין עצי פיצול מקוננים, אין מעבר פוקוס לפי כיוון, אין שינוי גודל בגרירה, והפריסות לא נשמרות ולא משוחזרות. הדברים האלה רשומים תחת TERM-004 ב־[features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
