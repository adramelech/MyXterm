---
title: "MobaXterm ל־Linux? MyXterm 0.1.0 ב־Linux"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm הוא ל־Windows בלבד. MyXterm 0.1.0 הוא לקוח SSH חינמי עם SFTP ל־Linux: .deb, .rpm או AppImage, Wayland ו־X11, keyring, פורטים טוריים.
image: assets/os/linux-hosts-dark.png
image_alt: דף Hosts ב־Linux עם sessions שמורים המסומנים PROD, STG ו־LAB, ערכת נושא כהה.
image_caption: Linux, 6 בדצמבר 2026. hosts להדגמה בכתובות של תיעוד.
source: 408f6d5d92db
---

MobaXterm היא תוכנה ל־Windows, ולכן אין MobaXterm ל־Linux. MyXterm היא חלופה חינמית בקוד פתוח: לקוח SSH עם דפדפן SFTP, ו־0.1.0 רצה על שולחנות עבודה של Linux ב־x64 תחת Wayland או X11 עם דרייבר Vulkan. הנה מה שעובד, איך מתקינים ומה עדיין לא נבדק. הפרטים, מכללי חלונות ועד קבוצת `dialout`, נמצאים במדריך החדש [MyXterm ב־Linux](/articles/myxterm-on-linux).

## התקנה

- **Debian, Ubuntu, Mint, Pop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. השאירו את ה־`./`, כדי ש־apt ישתמש בקובץ המקומי.
- **Fedora, RHEL ותואמות, openSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`, או `sudo zypper install` עם אותו קובץ.
- **בכל מקום אחר:** ה־AppImage (הוא דורש FUSE, או `--appimage-extract-and-run`) או ה־`.tar.gz` הנייד, ששומר את הנתונים שלו בתיקייה לצד התוכנה.

החבילות עדיין לא חתומות ב־GPG; בדקו אותן עם `sha256sum -c SHA256SUMS --ignore-missing`. כל הקבצים נמצאים ב[דף ההורדה](/download-linux).

בכל לילה ה־CI מתקין, מפעיל, משדרג ומסיר את החבילות בקונטיינרים חדשים: ה־`.deb` ב־Ubuntu 22.04, 24.04 ו־26.04 וב־Debian 12, ה־`.rpm` ב־Rocky Linux 9, ב־AlmaLinux 9 וב־Fedora, וה־AppImage ב־Ubuntu 24.04. ידנית, MyXterm רצה על שולחן עבודה GNOME של Ubuntu 26.04 תחת Wayland ו־X11.

## מה עובד

- **SSH** דרך ה־OpenSSH של המערכת כברירת מחדל, ולכן `~/.ssh/config`, ה־agent והמפתחות שלכם עובדים כמו במסוף. ה־hosts שב־`~/.ssh/config` מופיעים בסרגל הצד. אפשר לבחור את המנוע המובנה לכל session.
- **קבצים ו־Commander:** SFTP על אותו חיבור, והעתקה דו־חלונית בין המחשב שלכם לשרת.
- **סיסמאות** ב־Secret Service: GNOME Keyring, KWallet או KeePassXC. בלי אחד מהם, MyXterm אומרת זאת ולעולם לא חוזרת לקובץ.
- **קונסולות טוריות:** הוסיפו את עצמכם לקבוצה `dialout` (`uucp` ב־Arch) פעם אחת והתחברו מחדש.
- **Remote Desktop** בלשונית (עדיין ניסיוני), עם שרתי xrdp ו־Windows; Remmina או FreeRDP אם מעדיפים. VNC נפתח ב־vncviewer או ב־Remmina; לשונית VNC מובנית נמצאת ב[מפת הדרכים](/roadmap).
- **קיצורי מקלדת** עם Ctrl+Shift, כמו ב־GNOME Terminal.

צילומי המסך האלה הם משולחן עבודה של Linux ב־6 בדצמבר, עם SSH לאותו מחשב:

![לשונית מפוצלת לשתי חלוניות מסוף](/assets/os/linux-terminal-split-dark.png)
![כרטיס host key חדש עם ה־fingerprint מסוג SHA256](/assets/os/linux-hostkey-dark.png)
![מסוף SSH עם חלונית Files (SFTP) לצידו](/assets/os/linux-files-dark.png)
![Commander: המחשב הזה והשרת זה לצד זה, עם העתקה מאומתת](/assets/os/linux-commander-dark.png)
![session של SSH המסומן PROD בפס הזהות, בלשונית ובשורת המצב](/assets/os/linux-prod-strip-dark.png)

## מגבלות ידועות

- x64 בלבד, אין חתימות GPG ועדיין אין repository של apt או dnf.
- Wayland נבדק פחות מ־X11, ושולחנות עבודה שאינם GNOME לא נבדקו ידנית.
- לשונית Remote Desktop עדיין לא מצליחה להתחבר ל־GNOME Remote Desktop; הפניית X11 חלקית.
- serial עם מתאם אמיתי, ושיטות קלט כמו IBus ו־fcitx5, לא נבדקו ב־Linux.

## ספרו לנו

אתם על הפצה או שולחן עבודה אחרים? ספרו לנו איך הלך. פתחו [דיון ב־GitHub](https://github.com/adramelech/MyXterm/discussions) או [issue](https://github.com/adramelech/MyXterm/issues); רוב התיקונים יוצאים תוך שעות עד ימים.
