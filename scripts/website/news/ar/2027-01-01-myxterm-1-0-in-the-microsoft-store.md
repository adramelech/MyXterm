---
title: MyXterm 1.0 متوفر الآن في Microsoft Store
slug: myxterm-1-0-in-the-microsoft-store
publish: 2027-01-01
kind: announcement
summary: وافقت Microsoft على MyXterm 1.0.0: الإصدار المستقر لنظام Windows 11، مجانًا، بتوقيع Microsoft ودون تحذير SmartScreen.
source: 7f12c5a7d45d
---

وافقت Microsoft على **MyXterm 1.0.0**، وهو متوفر في Microsoft Store منذ 1 يناير 2027: [احصل على MyXterm من Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P). هذا هو الإصدار المستقر، وهو مجاني كما في كل طرق التثبيت الأخرى. توقّع Microsoft هذا الإصدار، لذلك لا يحذّر SmartScreen عند التثبيت. ويتطلب Windows 11.

![‏MyXterm: شجرة الجلسات على اليسار، وطرفية SSH في الوسط، ولوحة الملفات (SFTP) على اليمين.](/assets/shots1120/v1-workstation-dark.png)

## إذا كان MyXterm من المتجر مثبتًا لديك

كان المتجر يقدّم الإصدار 0.1.5 حتى الآن. يصل الإصدار الجديد تلقائيًا ولا يلزمك فعل شيء. وإن لم ترغب في الانتظار، فابحث عن التحديثات في تطبيق المتجر. تبقى جلساتك وإعداداتك وكلمات المرور المحفوظة في مكانها.

## ما الجديد مقارنة بالإصدار 0.1.5

- **سطح المكتب البعيد** عبر [Remote Desktop Gateway](/articles/rd-gateway-client-mac-windows-linux) وعلى [عدة شاشات](/articles/rdp-multiple-monitors-mac-windows)، مع الصوت والمجلدات المشتركة إذا سمحت بذلك.
- **FTP وFTPS وتخزين S3** في Commander ذي اللوحتين، إلى جانب SFTP.
- **مراقبة المضيف**: الحمل والذاكرة والقرص والشبكة لخادم Linux أثناء عملك، دون تثبيت أي شيء على الخادم.
- **طرفيات المسؤول**: موجه الأوامر وPowerShell في نافذة مستقلة، والآن في إصدار المتجر أيضًا.
- **خادم X لنظام Windows**، تجريبي ومتوقف حتى تشغّله لجلسة معينة.

تجد بقية الجديد مع الصور في [خبر الإصدار 1.0](/news/myxterm-1-0-0)، وكل التغييرات في [ملاحظات الإصدار](/docs/changelog#v1.0.0).

## المتجر أم التنزيل المباشر؟

- **Microsoft Store**: يتطلب Windows 11، بتوقيع Microsoft، ويحدّثه المتجر. ليس فيه وضع محمول ولا عنصر للمجلدات في قائمة مستكشف الملفات.
- **‎.zip و‎.msi وScoop وChocolatey**: لنظامي Windows 10 و11. هذه الملفات غير موقّعة رقميًا بعد، لذلك يحذّر SmartScreen قبل التشغيل الأول. الخطوات في [صفحة التنزيل لنظام Windows](/download-windows).

وصلت التنزيلات المباشرة إلى 1.0.1 بالفعل. يُصلح هذا الإصدار أساسًا تحديث ملف zip المحمول، وهو ما لا يستخدمه إصدار المتجر. تفحص Microsoft كل إصدار قبل نشره، لذلك قد يتأخر المتجر بضعة أيام.

## أخبرنا

هل يتصرف شيء في إصدار المتجر بخلاف ما تتوقع؟ ابدأ [نقاشًا على GitHub](https://github.com/adramelech/MyXterm/discussions) أو [افتح بلاغًا](https://github.com/adramelech/MyXterm/issues). نُصلح الأخطاء عادة خلال ساعات إلى أيام.
