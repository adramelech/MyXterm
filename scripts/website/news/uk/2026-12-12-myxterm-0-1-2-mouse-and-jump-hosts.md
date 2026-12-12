---
title: MyXterm 0.1.2: миша в mc і vim, jump-хости збережено
slug: myxterm-0-1-2-mouse-and-jump-hosts
publish: 2026-12-12
kind: announcement
summary: У MyXterm 0.1.2 миша працює в mc, htop, vim і tmux, jump-хости з ~/.ssh/config більше не губляться, а ще виправлено те, про що писали після 0.1.0.
source: 665698d1261f
---

[MyXterm v0.1.2](https://github.com/adramelech/MyXterm/releases/tag/v0.1.2) опубліковано на GitHub. Він виправляє те, про що користувачі повідомили після [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar). Дякуємо всім, хто писав, і користувачеві, який надіслав виправлення для [#196](https://github.com/adramelech/MyXterm/issues/196) разом із тестами.

## Додано

- **Миша в програмах у терміналі.** Midnight Commander, htop, vim з `mouse=a` і tmux тепер отримують клацання, перетягування та колесо, коли просять мишу ([#220](https://github.com/adramelech/MyXterm/issues/220)). Утримуйте **Shift**, щоб виділяти текст або гортати назад, як і раніше. Перевірено вручну в Windows 11, Linux і macOS.
- **Вікно пам’ятає свій розмір і місце** та повертається розгорнутим або на весь екран, якщо так було ([#212](https://github.com/adramelech/MyXterm/issues/212)).
- **Сесії RDP і VNC в імпорті з MobaXterm** із хостом, портом, ім’ям користувача (RDP), текою й коментарем. Сесії за SSH-шлюзом або RD Gateway пропускаються із зазначенням причини. Паролі, як і раніше, ніколи не імпортуються.

## Виправлено

- Хости з `~/.ssh/config` оминали свій jump-хост, коли його було задано через `ProxyCommand`, у блоці з шаблоном на кшталт `Host *.lab` або в блоці `Match` ([#205](https://github.com/adramelech/MyXterm/issues/205)). Тепер кожен хост розв’язується так, як це робить `ssh`. Хост, маршрут якого MyXterm не може визначити з певністю, не імпортується, а сповіщення називає його.
- Панель Files не стежила за текою термінала, коли оболонка не повідомляє її через OSC 7, як у стандартному bash ([#207](https://github.com/adramelech/MyXterm/issues/207)). На Linux-серверах вона тепер питає сервер на власному каналі, коли ви натискаєте Enter; у ваш термінал нічого не вводиться.
- Сесії MobaXterm зі збереженими обліковими даними імпортувалися з ім’ям користувача `[admin]`; тепер це `admin`.
- Відхилений вхід тепер називає способи, які пропонував сервер ([#208](https://github.com/adramelech/MyXterm/issues/208)); збій, про який там повідомили, ще вивчається.
- Settings та інші сторінки інструментів прокручуються, якщо вони вищі за вікно ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)).
- На малих або масштабованих екранах заголовок першого вікна опинявся над краєм екрана ([#221](https://github.com/adramelech/MyXterm/issues/221)). Тепер вікно вміщується.
- Частину тексту на сторінці Tunnels у темах Dark і High contrast було чорним ([#219](https://github.com/adramelech/MyXterm/issues/219)).
- Вкладка SSH із системним OpenSSH могла завершитися з помилкою «too long for Unix domain socket» ([#196](https://github.com/adramelech/MyXterm/issues/196)).
- RDP до Windows Server із ліцензуванням віддалених робочих столів завершувався помилкою «invalid securityHeaderFlags» ([#199](https://github.com/adramelech/MyXterm/pull/199)). Перевірено вручну на такому сервері.
- Пакет для Microsoft Store тепер дотримується політики віртуалізації Store ([#209](https://github.com/adramelech/MyXterm/pull/209)), тому потребує Windows 11. У Windows 10 використовуйте пакет .msi, zip або winget.
- Введення в COM-порт у Windows зависало, поки порт чекав на дані ([#217](https://github.com/adramelech/MyXterm/issues/217)).
- Закриття вікна кнопкою X тепер завершує журнали сесій, як Quit.

У [примітках до релізу](/docs/changelog#v0.1.2) є всі записи, зокрема оновлення безпеки коду підпису P-521.

## Що ще не перевірено

- Послідовний порт у Windows, виправлення сокета і вміщення на малих екранах: лише автоматичні тести.
- Виділення через Shift+перетягування в mc, htop, vim і tmux: лише автоматичні тести.
- Розмір і місце вікна: перевірено вручну в macOS, а розгорнуте вікно — у Linux; у Windows ні.
- Обидва імпорти: перевірено вручну на тестових файлах, але не через справжній jump-хост.
- Follow terminal folder: на Check Point ще ні.
- Кольори Tunnels: у Linux перевірено не повністю.
- Пакет для Store: ще не встановлювали зі Store.

## Оновлення

Завантажте 0.1.2 зі [сторінки завантаження](/download). Звіряйте кожен файл із `SHA256SUMS` ([як](/articles/is-myxterm-safe-to-install)).

Щось досі не так або чогось бракує? Почніть обговорення в [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) або [створіть завдання](https://github.com/adramelech/MyXterm/issues). Зазвичай ми відповідаємо за кілька годин, щонайбільше за кілька днів.
