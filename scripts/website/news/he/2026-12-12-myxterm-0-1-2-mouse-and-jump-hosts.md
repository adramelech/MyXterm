---
title: MyXterm 0.1.2: העכבר ב־mc וב־vim, ו־jump hosts נשמרים
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: MyXterm 0.1.2 מביא את העכבר ל־mc, ל־htop, ל־vim ול־tmux, שומר את ה־jump hosts של ‎~/.ssh/config ומתקן את מה שמשתמשים דיווחו עליו אחרי 0.1.0.
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) פורסם ב־GitHub. הוא מתקן את מה שמשתמשים דיווחו עליו אחרי [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). תודה לכל מי שכתבו, ולמשתמש ששלח תיקון עם בדיקות ל־[#196](https://github.com/adramelech/MyXterm/issues/196).

## Added

- **העכבר בתוכנות מסוף.** Midnight Commander, ‏htop, ‏vim עם `mouse=a` ו־tmux מקבלים עכשיו קליקים, גרירות וגלגלת כשהם מבקשים את העכבר ([#220](https://github.com/adramelech/MyXterm/issues/220)). החזיקו **Shift** כדי לבחור טקסט או לגלול אחורה כמו קודם. נבדק ידנית ב־Windows 11, ב־Linux וב־macOS.
- **החלון זוכר את הגודל והמיקום שלו**, וחוזר מוגדל או במסך מלא אם כך היה ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **sessions של RDP ו־VNC בייבוא מ־MobaXterm**, עם host, פורט, שם משתמש (RDP), תיקייה והערה. sessions שמאחורי שער SSH או RD Gateway מדולגים, עם ציון הסיבה. סיסמאות עדיין אף פעם לא מיובאות.

## Fixed

- hosts מ־`~/.ssh/config` עקפו את ה־jump host שלהם כשהוא הוגדר באמצעות `ProxyCommand`, בבלוק עם wildcard כמו `Host *.lab` או בבלוק `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)). עכשיו כל host נפתר כפי ש־`ssh` פותר אותו. host שאת המסלול שלו MyXterm לא יכול להיות בטוח בו לא מיובא, והודעה מציינת אותו בשמו.
- פאנל Files לא עקב אחרי תיקיית המסוף כשה־shell לא מדווח עליה ב־OSC 7, כמו ב־bash רגיל ([#207](https://github.com/adramelech/MyXterm/issues/207)). בשרתי Linux הוא שואל עכשיו את השרת בערוץ משלו כשלוחצים Enter; שום דבר לא מוקלד במסוף שלכם.
- sessions של MobaXterm עם פרטי הזדהות שמורים יובאו עם שם המשתמש `[admin]`; עכשיו הוא `admin`.
- סירוב להתחברות מציין עכשיו את השיטות שהשרת הציע ([#208](https://github.com/adramelech/MyXterm/issues/208)); הכשל שדווח שם עדיין נבדק.
- ההגדרות ושאר דפי הכלים גוללים כשהם גבוהים מהחלון ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- במסכים קטנים או מוגדלים, שורת הכותרת של החלון הראשון הייתה מעל המסך ([#221](https://github.com/adramelech/MyXterm/issues/221)). עכשיו החלון נכנס למסך.
- חלק מהטקסט בדף Tunnels היה שחור בערכות הנושא Dark ו־High contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- לשונית SSH על OpenSSH של המערכת יכלה להיסגר עם "too long for Unix domain socket" ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- RDP ל־Windows Server עם רישוי Remote Desktop נכשל עם "invalid securityHeaderFlags" ([#199](https://github.com/adramelech/MyXterm/pull/199)). נבדק ידנית מול שרת כזה.
- חבילת Microsoft Store עוקבת עכשיו אחרי מדיניות הווירטואליזציה של ה־Store ([#209](https://github.com/adramelech/MyXterm/pull/209)), ולכן היא דורשת Windows 11. ב־Windows 10 השתמשו ב־.msi, ב־zip או בחבילת winget.
- הקלדה בפורט COM ב־Windows נתקעה בזמן שהפורט המתין לנתונים ([#217](https://github.com/adramelech/MyXterm/issues/217)).
- סגירת החלון בכפתור ה־X מסיימת עכשיו את יומני ה־session, כמו Quit.

ב־[הערות הגרסה](/docs/changelog#v0.1.2) יש כל רשומה, כולל עדכון אבטחה לקוד החתימה P-521.

## Not tested yet

- Serial ב־Windows, תיקון ה־socket וההתאמה למסך קטן: בדיקות אוטומטיות בלבד.
- בחירה עם Shift+גרירה מעל mc, ‏htop, ‏vim ו־tmux: בדיקות אוטומטיות בלבד.
- הגודל והמיקום של החלון: נבדק ידנית ב־macOS, ומוגדל ב־Linux; לא ב־Windows.
- שני הייבואים: נבדקו ידנית עם קובצי בדיקה, לא דרך jump host אמיתי.
- מעקב אחרי תיקיית המסוף: עדיין לא ב־Check Point.
- צבעי דף Tunnels: לא נבדקו במלואם ב־Linux.
- חבילת ה־Store: עדיין לא הותקנה מה־Store.

## Update

הורידו את 0.1.2 מ־[דף ההורדה](/download). בדקו כל קובץ מול `SHA256SUMS` ([איך](/articles/is-myxterm-safe-to-install)).

משהו עדיין לא עובד או חסר? פתחו דיון ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) או [פתחו issue](https://github.com/adramelech/MyXterm/issues). בדרך כלל אנחנו עונים תוך שעות, ולכל היותר תוך כמה ימים.
