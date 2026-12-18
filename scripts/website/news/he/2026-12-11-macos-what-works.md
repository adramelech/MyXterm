---
title: "MobaXterm ל־Mac? MyXterm 0.1.0 ב־macOS"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm הוא ל־Windows בלבד. MyXterm 0.1.0 הוא לקוח SSH חינמי עם SFTP ל־Mac: .dmg מאושר (notarized) או Homebrew, ~/.ssh/config, Keychain, RDP בלשונית.
image: assets/shots1120/hosts-dark.png
image_alt: דף Hosts ב־Mac עם sessions שמורים המסומנים PROD, STG ו־LAB, ערכת נושא כהה.
image_caption: macOS, 6 בדצמבר 2026. hosts להדגמה בכתובות של תיעוד.
source: 5b4114111f66
---

MobaXterm היא תוכנה ל־Windows, ולכן אין MobaXterm ל־Mac. MyXterm היא חלופה חינמית בקוד פתוח: לקוח SSH עם דפדפן SFTP, שמפותח על Mac. 0.1.0 רצה על Macs עם Apple silicon, ועם חבילה נפרדת גם על Macs עם Intel. הנה מה שעובד, איך מתקינים ומה עדיין לא נבדק. הפרטים, מ־Gatekeeper ועד שמות של התקנים טוריים, נמצאים במדריך החדש [MyXterm ב־macOS](/articles/myxterm-on-macos).

## התקנה

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`, ו־`brew upgrade --cask myxterm` לעדכון.
- **דיסק אימג':** ה־`.dmg` מ[דף ההורדה](/download-macos); גררו את MyXterm אל Applications. יש שם גם `.zip` עם אותה אפליקציה.

האפליקציה חתומה ב־Developer ID ומאושרת (notarized) בידי Apple, ולכן macOS שואלת רק פעם אחת אם לפתוח אפליקציה שהורדה מהאינטרנט. אפשר עדיין לבדוק את הקובץ עם `shasum -a 256` מול `SHA256SUMS`.

## מה עובד

- **SSH** דרך ה־OpenSSH של המערכת כברירת מחדל, ולכן `~/.ssh/config`, ה־agent והמפתחות שלכם עובדים כמו ב־Terminal. ה־hosts שב־`~/.ssh/config` מופיעים בסרגל הצד. אפשר לבחור את המנוע המובנה לכל session.
- **קבצים ו־Commander:** SFTP לצד המסוף על אותו חיבור, והעתקה דו־חלונית בין ה־Mac לשרת.
- **סיסמאות** ב־login keychain שלכם, לא מסונכרנות ל־iCloud ולעולם לא בקובץ. Secure Keyboard Entry פעיל כשהמקלדת בשדה סיסמה.
- **קיצורי מקלדת** עם ⌘, שורת תפריטים מקורית, ו־Option as Meta כשרוצים.
- **Remote Desktop** בלשונית (עדיין ניסיוני), כך ששולחן העבודה של שרת Windows נמצא לצד ה־sessions של SSH. VNC נפתח באפליקציית שיתוף מסך (Screen Sharing); לשונית VNC מובנית נמצאת ב[מפת הדרכים](/roadmap).
- **קונסולות טוריות** בהתקני `/dev/cu.*`, והפניית X11 עם XQuartz.

צילומי המסך האלה הם מ־macOS ב־6 בדצמבר, מחוברים למכונות המעבדה של הפרויקט:

![session של SSH מפוצל לשתי חלוניות, עם חלונית Files פתוחה על /etc בשרת](/assets/remote/ssh-files.png)
![כרטיס host key חדש עם ה־fingerprint מסוג SHA256](/assets/shots1120/hostkey-dark.png)
![Commander: תיקיית Applications של ה־Mac הזה ו־/var/log של השרת זה לצד זה](/assets/remote/ssh-commander.png)
![session של SSH המסומן PROD בפס הזהות, בלשונית ובשורת המצב](/assets/shots1120/prod-strip-dark.png)
![שולחן עבודה של Windows 11 דרך Remote Desktop בלשונית של MyXterm](/assets/remote/rdp-windows.png)

## מגבלות ידועות

- חבילת ה־Intel רק הופעלה ב־CI ולא נוסתה ידנית, ושום דבר לא נבדק ב־macOS לפני גרסה 26.
- הפניית X11 חלקית, ולשונית Remote Desktop עדיין לא מצליחה להתחבר ל־GNOME Remote Desktop.
- הזום של המסוף לא נשמר אחרי הפעלה מחדש.
- serial נבדק על זוג פורטים וירטואליים, לא עם מתאם USB אמיתי.

## ספרו לנו

משהו מוזר ב־Mac שלכם? פתחו [דיון ב־GitHub](https://github.com/adramelech/MyXterm/discussions) או [issue](https://github.com/adramelech/MyXterm/issues). רוב התיקונים יוצאים תוך שעות עד ימים.
