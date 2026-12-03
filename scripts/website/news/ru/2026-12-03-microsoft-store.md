---
title: MyXterm теперь в Microsoft Store
slug: microsoft-store
publish: 2026-12-03
kind: announcement
summary: MyXterm есть в Microsoft Store. Версию из Store подписывает Microsoft, поэтому Windows не показывает предупреждение SmartScreen, а Store сам её обновляет.
source: dd15bca6e368
---

MyXterm прошёл проверку Microsoft и теперь есть в Microsoft Store: [apps.microsoft.com/detail/9P17PJMVCL8P](https://apps.microsoft.com/detail/9P17PJMVCL8P). Это то же бесплатное приложение, без аккаунта и без телеметрии, и Store ничего за него не берёт.

## Что нового

### Установка из Store

Откройте [страницу в Store](https://apps.microsoft.com/detail/9P17PJMVCL8P) и нажмите **Получить** (Get) или **Установить** (Install). Или в терминале:

```
winget install --id 9P17PJMVCL8P --source msstore
```

После установки MyXterm появится в меню «Пуск», а команда `myxterm` будет работать в любом терминале.

### Без предупреждения SmartScreen

До сих пор пользователи Windows скачивали с GitHub неподписанный .msi или .zip, и Microsoft Defender SmartScreen часто отвечал окном «Система Windows защитила ваш компьютер». Версию из Store Microsoft подписывает при публикации, поэтому Windows устанавливает и открывает её без этого предупреждения. Почему так, объясняет наша статья [Безопасно ли устанавливать MyXterm?](/articles/is-myxterm-safe-to-install).

### Обновления через Store

Store сам устанавливает новые версии. Поэтому собственная проверка обновлений MyXterm в версии из Store выключена; больше ничего не меняется.

## Что остаётся как было

- Файлы .msi и .zip на [странице загрузки для Windows](/download-windows) никуда не делись: для компьютеров без Store, для переносного использования и для компаний, которые развёртывают программы по-своему. Они пока не подписаны, поэтому SmartScreen может о них предупреждать; сверяйте их с `SHA256SUMS`.

## Ещё не проверено

- Версии из Store нужна 64-разрядная Windows 10 версии 2004 или новее либо Windows 11. Мы проверили её не на всех редакциях Windows, а на Windows on Arm не проверяли вовсе.
- Переход с .msi на версию из Store на одном компьютере вручную ещё не проверяли. Если что-то потеряется или задвоится, пожалуйста, сообщите нам.

Установили? Расскажите, как всё прошло, в [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions).
