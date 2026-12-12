---
title: Про що користувачі попросили за перший тиждень
slug: first-week-user-requests
publish: 2026-12-12
kind: announcement
summary: Миша в mc і vim, jump-хости з ~/.ssh/config, вікно, що пам’ятає своє місце: про що повідомили після 0.1.0 і який стан кожного пункту.
source: 066e0f1c8a74
---

За тиждень після виходу [0.1.0](/news/myxterm-0-1-0) і [0.1.1](/news/myxterm-0-1-1-terminal-scrollbar) користувачі відкривали завдання (issues) на GitHub і залишали коментарі під публікаціями про запуск. Дякуємо всім, хто написав, а надто тим, хто додав кроки відтворення, знімки екрана, а одного разу — готове виправлення з тестами. Нижче — стан справ на 11 грудня 2026 р.

## Виправлено, увійде в 0.1.2

Ці виправлення написано, і вони проходять перевірку перед наступним релізом, 0.1.2; їх зібрано в [одному pull request](https://github.com/adramelech/MyXterm/pull/232). **Версія 0.1.2 ще не вийшла.** Більшість виправлень поки перевірено автоматичними тестами, а не вручну в кожній ОС; ручна перевірка у Windows, Linux і macOS відбудеться до релізу.

| Повідомлення | Що змінюється в 0.1.2 |
|---|---|
| Миша не працює в Midnight Commander, htop, vim і tmux через SSH ([#220](https://github.com/adramelech/MyXterm/issues/220)) | Клацання, перетягування й коліщатко доходять до програм, які запитують мишу. Щоб виділити текст, як раніше, утримуйте Shift. |
| Хост із `ProxyCommand` у `~/.ssh/config` підключався напряму, в обхід jump-хоста ([#205](https://github.com/adramelech/MyXterm/issues/205)) | Хости розбираються так само, як це робить `ssh`; хост із неясним маршрутом не імпортується, і MyXterm його називає, але ніколи не імпортує без jump-хоста. |
| Панель Files не стежила за `cd` ([#207](https://github.com/adramelech/MyXterm/issues/207)) | На Linux-серверах вона стежить за текою термінала без жодного налаштування оболонки. |
| Сесії, імпортовані з MobaXterm, не могли увійти ([#208](https://github.com/adramelech/MyXterm/issues/208)) | Користувач збережених облікових даних на кшталт `[admin]` імпортується як `admin`. Ще одну помилку входу на одному сервері ми поки з’ясовуємо. |
| Settings та інші службові сторінки не прокручувалися ([#175](https://github.com/adramelech/MyXterm/issues/175), [#203](https://github.com/adramelech/MyXterm/issues/203)) | Тепер вони прокручуються, якщо не вміщаються у вікно. |
| Вікно не запам’ятовувало розмір і положення ([#212](https://github.com/adramelech/MyXterm/issues/212)); на малих екранах або з масштабуванням його заголовок був поза досяжністю ([#221](https://github.com/adramelech/MyXterm/issues/221)) | Розмір, положення й розгорнутий стан запам’ятовуються, а перше вікно вміщається на екран. |
| Нечитабельний текст на сторінці Tunnels у темах Dark і High Contrast ([#219](https://github.com/adramelech/MyXterm/issues/219)) | Текст відповідає темі оформлення. |
| SSH-вкладка завершується з помилкою «too long for Unix domain socket» ([#196](https://github.com/adramelech/MyXterm/issues/196)) | Виправлено патчем і тестами від автора повідомлення; уже злито. |
| RDP до сервера Windows із ліцензуванням віддалених робочих столів не підключається | Вкладка RDP відповідає на запити сервера під час ліцензування ([#199](https://github.com/adramelech/MyXterm/pull/199)). З таким сервером ще не перевірено. |

Крім того, у 0.1.2 імпорт із MobaXterm переносить і сесії RDP та VNC.

## Чекаємо подробиць

Serial-консолі зависають на швидкостях 115200 і 1,5 Мбод у Windows ([#217](https://github.com/adramelech/MyXterm/issues/217)). Ми попросили назвати чип USB-serial-адаптера, версію Windows і що саме перестає працювати.

## У планах

На [дорожній карті](/roadmap#feedback), поки без термінів:

- Перепризначення сполучень клавіш у Settings і передавання Ctrl+PgUp / Ctrl+PgDn у vim замість перемикання вкладок ([#201](https://github.com/adramelech/MyXterm/issues/201)).
- Панель історії команд із фільтром, де подвійне клацання вставляє команду ([#202](https://github.com/adramelech/MyXterm/issues/202)).
- Вибір шрифтів термінала й інтерфейсу ([#212](https://github.com/adramelech/MyXterm/issues/212)) і розмір шрифту термінала за замовчуванням ([#225](https://github.com/adramelech/MyXterm/issues/225)).
- Переміщення вкладок перетягуванням і з клавіатури ([#213](https://github.com/adramelech/MyXterm/issues/213)).
- Тип термінала для кожної сесії, наприклад `vt100` для старого мережевого обладнання ([#220](https://github.com/adramelech/MyXterm/issues/220)).
- Текст із буфера обміну у вікні підтвердження багаторядкового вставлення ([#226](https://github.com/adramelech/MyXterm/issues/226)).
- Закриття активних сесій без запитання, крім сесій PROD ([#227](https://github.com/adramelech/MyXterm/issues/227)).
- Власний порядок збережених сесій перетягуванням ([#228](https://github.com/adramelech/MyXterm/issues/228)).
- З коментарів: спільна тека або файл сесій для команди, XMODEM і YMODEM для serial-консолей на додачу до наявного ZMODEM, а також сніпети й макроси.

WinGet ([#215](https://github.com/adramelech/MyXterm/issues/215)) у роботі: пакет надіслано, і він чекає на модератора WinGet.

## Напишіть нам

Знайшли щось іще? [Створіть завдання (issue)](https://github.com/adramelech/MyXterm/issues) або почніть обговорення в [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions). Зазвичай виправлення виходять протягом кількох годин або днів.
