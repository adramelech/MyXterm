---
title: MyXterm ל־Mac חתום ומאושר (notarized) על ידי Apple; Microsoft Store מגיע עם RC1
slug: mac-signed-and-notarized
publish: 2026-12-03
kind: announcement
summary: גרסאות ה־build ל־Mac חתומות כעת ב־Developer ID ומאושרות על ידי Apple, כך ש־macOS פותחת אותן בלי אזהרות. Microsoft Store ו־Homebrew מגיעים עם RC1.
source: 52271690d222
---

עד היום, כל הורדה של MyXterm ל־Mac הייתה לא חתומה, ו־macOS אמרה זאת במפורש: "unidentified developer", ולפעמים אפילו "damaged". זה משתנה עכשיו. כל מה שכתוב כאן משקף את המצב ב־3 בדצמבר 2026.

## מה חדש

### חתום ומאושר (notarized) ב־macOS

גרסאות build ל־Mac מהענף הראשי חתומות כעת ב־Apple Developer ID של הפרויקט, **Developer ID Application: Pavel Stegnii**, ומאושרות על ידי Apple ([#98](https://github.com/adramelech/MyXterm/pull/98)). בדקנו את הראשונה, build 0bbbf8d, ביומן ה־build: `spctl` מדווח `source=Notarized Developer ID` גם עבור האפליקציה וגם עבור ה־.dmg, ואישור ה־notarization מוצמד (stapled) לשניהם. "מוצמד" אומר שה־Mac יכול לבדוק את האישור בלי לפנות קודם ל־Apple.

המשמעות עבורכם: לחיצה כפולה פותחת את MyXterm. בפעם הראשונה macOS שואלת פעם אחת אם לפתוח אפליקציה שהורדה מהאינטרנט, כמו לגבי כל אפליקציה מחוץ ל־App Store. אין צורך לעבור אל **Privacy & Security** ל־**Open Anyway**, ואין צורך בפקודת `xattr`. המאמר [Is MyXterm safe to install?](/articles/is-myxterm-safe-to-install) מראה איך לבדוק את החתימה בעצמכם ב־Terminal.

גם הסמל החדש **Trail** נמצא באפליקציה: ה־Dock וה־Finder מציגים אותו ([#96](https://github.com/adramelech/MyXterm/pull/96), [#108](https://github.com/adramelech/MyXterm/pull/108)). חלון About עדיין מציג את האריח הישן; התיקון נמצא בסקירה.

### Homebrew, עם RC1

ה־tap של Homebrew מוכן. לאחר פרסום v0.1.0-rc.1, הפקודה הזו תתקין release candidates:

```
brew install --cask adramelech/tap/myxterm@rc
```

היא עדיין לא עובדת: ה־cask הראשון נכנס ל־tap יחד עם RC1.

### Microsoft Store, עם RC1

חשבון המפתח ושם האפליקציה ב־Store הוגדרו. המשימה ששולחת כל גרסה ל־Store מתוך צינור הפרסום נמצאת בסקירה. הגרסה הראשונה תישלח ל־Microsoft יחד עם RC1. הסקירה של Microsoft אורכת בדרך כלל יום עד שלושה ימי עסקים. לאחר האישור, דף ה־Store יהיה apps.microsoft.com/detail/9P17PJMVCL8P. הוא עדיין לא פעיל, ו־MyXterm אינה ב־Store כרגע.

למה ה־Store חשוב: Microsoft חותמת על מה שהיא מספקת, ולכן התקנה מה־Store לא מציגה אזהרת SmartScreen. קובצי ה־.msi וה־.zip ב־GitHub עדיין לא חתומים בינתיים, ולכן Windows עשויה להזהיר לגביהם.

## תוקן

- ההודעות "damaged" ו־"unidentified developer" ב־macOS, עבור גרסאות build החל מ־0bbbf8d.
- סמל ה־Dock הריק ב־macOS העדכנית ([#88](https://github.com/adramelech/MyXterm/discussions/88)).

## עדיין לא נבדק

- החתימה נבדקה ביומן ה־build, ועדיין לא על ידי הורדת גרסת תצוגה מקדימה ל־Mac נקי ופתיחתה.
- גרסאות ה־build ל־Mac הן ל־Apple silicon בלבד. עדיין אין build ל־Intel.
- את פקודת Homebrew ואת דף ה־Store אפשר לבדוק רק לאחר ש־RC1 קיימת.

כל הורדה עדיין מגיעה עם קובץ `SHA256SUMS`, ו־MyXterm נשארת חינמית, ללא חשבון וללא טלמטריה. שאלות, או אזהרה שאתם עדיין רואים? ספרו לנו ב־[GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
