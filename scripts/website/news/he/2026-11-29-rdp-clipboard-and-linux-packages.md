---
title: העתקה והדבקה בלשוניות RDP, וחבילות Linux שרצות על יותר מערכות
slug: rdp-clipboard-and-linux-packages
publish: 2026-11-29
kind: announcement
summary: טקסט וקבצים עוברים עכשיו בין המחשב שלכם ללשונית RDP בשני הכיוונים. בנוסף, תיקונים לחבילות Linux ולערכת הנושא High contrast.
source: 8ee8256d808e
---

העבודה הזו נמצאת בסקירה ובבדיקה; היא תגיע לגרסת התצוגה המקדימה הבאה כשהסקירות יסתיימו. קודם מה חדש, אחר כך מה תוקן.

## נוסף

### העתקה והדבקה של טקסט בלשוניות RDP

טקסט עובר עכשיו בשני הכיוונים בין המחשב שלכם ל־session המרוחק ([501154b](https://github.com/adramelech/MyXterm/commit/501154b)).

- העתיקו ב־Mac או במחשב Windows, לחצו בתוך שולחן העבודה המרוחק והדביקו. ב־macOS גם **⌘C, ⌘X ו־⌘V** עובדים ב־session המרוחק; הם נשלחים כ־Ctrl+C/X/V, כמו בלקוח ה־Mac של Microsoft עצמה.
- העתיקו ב־session המרוחק והדביקו במחשב שלכם.
- הטקסט שלכם עובר רק כשהצד המרוחק מבקש אותו בזמן שהמקלדת אצל אותה לשונית; עד 1 MB, אף פעם לא נחתך.
- צד מרוחק שמעתיק משהו מעצמו לא יכול להחליף את תוכן לוח ההעתקה שלכם: הטקסט מגיע אליו רק מיד אחרי שהשתמשתם בלשונית. אחרת מופיע בפס הלשונית **Copy remote text**.
- ב־hosts של production (PROD) הטקסט שלכם עובר רק כשאתם מדביקים, והדבקה של כמה שורות דורשת לחיצה שנייה.

נבדק ידנית מול Windows Server 2022.

### העתקת קבצים אל לשוניות RDP ומהן

גם קבצים עובדים, בשני הכיוונים ([e3b3dd9](https://github.com/adramelech/MyXterm/commit/e3b3dd9), [caf639c](https://github.com/adramelech/MyXterm/commit/caf639c)).

- **מהמחשב שלכם:** העתיקו קבצים ב־Finder או ב־Explorer ולחצו ⌘V או Ctrl+V בתיקייה מרוחקת. אפשר גם לגרור קבצים אל שולחן העבודה המרוחק או להשתמש ב־**Send files…**. הקבצים יוצאים מלוח ההעתקה המרוחק כשעוזבים את הלשונית.
- **מהצד המרוחק:** העתיקו שם קבצים, והעתקות קטנות (עד 256 MB ו־200 קבצים) מגיעות ללוח ההעתקה שלכם, מוכנות להדבקה ב־Finder או ב־Explorer. העתקות גדולות יותר ממתינות ל־**Copy to clipboard** או ל־**Save remote files…**.
- שום דבר לא נדרס: קובץ שכבר קיים מקבל שם חדש, כמו "report (1).pdf". שמות מסוכנים מדולגים ומופיעים ברשימה. קבצים שנשמרו מסומנים כמורדים, כמו בדפדפן.
- לא ל־hosts של PROD. תיקיות עדיין לא מועתקות.

נבדק מול Windows Server 2022: שני קבצים בכל כיוון הגיעו בייט לבייט.

### RDP בלשונית מחבילות ה־Linux

החבילות `.deb`, `.rpm` ו־AppImage כוללות עכשיו את תהליך העזר של RDP, כך ש־RDP בלשונית עובד מיד אחרי ההתקנה ([65b0e65](https://github.com/adramelech/MyXterm/commit/65b0e65)). במחשב שאין בו לקוח RDP משלו (בלי Remmina או FreeRDP), sessions של RDP נפתחים בלשונית של MyXterm במקום להציג שגיאה ([1a71b27](https://github.com/adramelech/MyXterm/commit/1a71b27)).

## תוקן

- **חבילות Linux במערכות ישנות יותר.** ה־`.rpm` לא הותקן ב־Rocky Linux 9, כי התוכנית דרשה ספריית C חדשה יותר ממה שיש ב־RHEL 9, ב־Debian 12 או ב־Ubuntu 22.04. עכשיו היא נבנית עבור המערכות האלה ואילך, וה־build בודק זאת ([388e297](https://github.com/adramelech/MyXterm/commit/388e297)). נבדק ב־Rocky Linux 9.9: מותקן ועולה.
- **הארכיון הנייד של Linux ב־Ubuntu desktop נקי.** ה־`.tar.gz` לא עלה כי שתי ספריות מקלדת קטנות חסרות בהתקנת Ubuntu רגילה. הארכיון וה־AppImage נושאים אותן עכשיו ([e2d7a8a](https://github.com/adramelech/MyXterm/commit/e2d7a8a)).
- **טקסט לבן בערכת הנושא High contrast.** טקסט מסוף בלבן טהור צויר בשחור על שחור, ולכן פקודות ורוב הפלט נעלמו. התגלה ב־Linux; השפיע על כל המערכות ([c1e37f6](https://github.com/adramelech/MyXterm/commit/c1e37f6)).
- **שני תיקונים ללוח ההעתקה שהתגלו בזמן הבדיקות:** הודעה מיושנת על "קבצים בלוח ההעתקה המרוחק", ו־Save ששבר העתקה ללוח ההעתקה שעדיין רצה ([0ee3695](https://github.com/adramelech/MyXterm/commit/0ee3695), [caf639c](https://github.com/adramelech/MyXterm/commit/caf639c)).

## עוד לא נבדק

העתקת קבצים מ־session של Windows והדבקתם ב־Finder, העתקה והדבקה עם שרתי xrdp ו־GNOME, שמירה ל־USB שפורמט כ־FAT או exFAT, והעתקות גדולות מאוד.

ניסיתם? ספרו לנו מה עבד ב־[issue](https://github.com/adramelech/MyXterm/issues).
