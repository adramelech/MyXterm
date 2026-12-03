---
title: MyXterm тепер у Microsoft Store
slug: microsoft-store
publish: 2026-12-03
kind: announcement
summary: MyXterm є в Microsoft Store. Версію зі Store підписує Microsoft, тож Windows не показує попередження SmartScreen, а Store сам її оновлює.
source: dd15bca6e368
---

MyXterm пройшов перевірку Microsoft і тепер є в Microsoft Store: [apps.microsoft.com/detail/9P17PJMVCL8P](https://apps.microsoft.com/detail/9P17PJMVCL8P). Це той самий безкоштовний застосунок, без облікового запису й без телеметрії, і Store нічого за нього не бере.

## Що нового

### Встановлення зі Store

Відкрийте [сторінку в Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) і натисніть **Отримати** (Get) або **Інсталювати** (Install). Або в терміналі:

```
winget install --id 9P17PJMVCL8P --source msstore
```

Після встановлення MyXterm з’явиться в меню «Пуск», а команда `myxterm` працюватиме в будь-якому терміналі.

### Без попередження SmartScreen

Досі користувачі Windows завантажували з GitHub непідписаний .msi або .zip, і Microsoft Defender SmartScreen часто відповідав вікном «Windows захистив ваш ПК». Версію зі Store Microsoft підписує під час публікації, тож Windows встановлює й відкриває її без цього попередження. Чому так, пояснює наша стаття [Чи безпечно встановлювати MyXterm?](/articles/is-myxterm-safe-to-install).

### Оновлення через Store

Store сам встановлює нові версії. Тому власна перевірка оновлень MyXterm у версії зі Store вимкнена; більше нічого не змінюється.

## Що лишається як було

- Файли .msi і .zip на [сторінці завантаження для Windows](/download-windows) нікуди не зникли: для комп’ютерів без Store, для портативного використання і для компаній, які розгортають програми по-своєму. Їх поки не підписано, тож SmartScreen може про них попереджати; звіряйте їх із `SHA256SUMS`.

## Ще не перевірено

- Версії зі Store потрібна 64-розрядна Windows 10 версії 2004 або новіша чи Windows 11. Ми перевірили її не на всіх редакціях Windows, а на Windows on Arm не перевіряли зовсім.
- Перехід із .msi на версію зі Store на одному комп’ютері вручну ще не перевіряли. Якщо щось загубиться або задвоїться, будь ласка, повідомте нам.

Встановили? Розкажіть, як усе пройшло, у [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
