---
title: قريبًا في MyXterm: اتصال RDP بخادم Windows Server 2012 R2 وجلسات SSH للملفات فقط
slug: rdp-old-windows-files-only-ssh
publish: 2026-12-30
kind: announcement
summary: دُمج بعد MyXterm 1.0.1: سطح المكتب البعيد لخوادم Windows القديمة، وجلسات SSH تفتح الملفات فقط، واستبدال شهادة تغيّرت.
source: a622c86232ef
---

بعد ثلاثة أيام من [MyXterm 1.0.1](/news/myxterm-1-0-1) طالت قائمة الإصدار التالي. كتب @bolausson جزءًا كبيرًا منها. ولم يدخل أي منها بعد في إصدار منشور: ما زال 1.0.1 هو الأحدث، وآخر إصدار معاينة، بتاريخ 28 ديسمبر، أقدم من هذه التغييرات.

## أُضيف

- **جلسات SSH تفتح الملفات فقط** ([#516](https://github.com/adramelech/MyXterm/pull/516)). يُسمح لبعض الحسابات بنقل الملفات دون الحصول على طرفية. كان MyXterm يطلب الطرفية أولًا، فتنتهي الجلسة بخطأ. الآن يفتح الخيار “Open as: Files only” في محرر الجلسة لوحتي الملفات مباشرة. وعندما يغلق الخادم الطرفية فورًا، تعرض علامة التبويب “Open files”.
- **استبدال شهادة تغيّرت** ([#530](https://github.com/adramelech/MyXterm/pull/530)). يجدّد Windows شهادة سطح المكتب البعيد كل ستة أشهر تقريبًا. يتوقف MyXterm عندها، وهذا هو الصواب، لكن المتابعة كانت تتطلب تعديل ملف. الآن تحتوي البطاقة على “Replace certificate…”: تعرض البصمتين وتسأل مرة أخرى. ومع مضيف PROD تكتب نهاية البصمة الجديدة. يعمل ذلك مع RDP وRD Gateway وFTPS وS3.
- **مساحة أكبر في النافذة**، من عمل @bolausson. لقائمة الجلسات ولوحة الملفات مقبض لإخفائهما أو تغيير عرضهما ([#522](https://github.com/adramelech/MyXterm/pull/522))، ولقائمة عمليات النقل ارتفاع خاص بها ([#531](https://github.com/adramelech/MyXterm/pull/531))، وتعرض قائمة الجلسات المضغوطة صفوفًا أكثر ([#533](https://github.com/adramelech/MyXterm/pull/533)).
- **بحث أقل**، من عمل @bolausson. تختار مجلد الجلسة وبيانات الدخول المحفوظة من قائمة قابلة للبحث ([#518](https://github.com/adramelech/MyXterm/pull/518))، وتجمع قائمة فرعية واحدة كل خيارات الاستيراد ([#519](https://github.com/adramelech/MyXterm/pull/519)).
- **نسخ نص الرسائل**، من عمل @bolausson: خطأ أو بصمة، من البطاقة مباشرة ([#532](https://github.com/adramelech/MyXterm/pull/532)).

## أُصلح

- **سطح المكتب البعيد إلى Windows Server 2012 R2 و2008 R2** ([#534](https://github.com/adramelech/MyXterm/pull/534)). مع الشهادة التي ينشئها Windows بنفسه لا تعرض هذه الخوادم إلا خوارزميات تشفير قديمة، فكان الاتصال ينقطع أثناء مصافحة TLS. يعرض MyXterm الآن واحدة منها كخيار أخير، فتواصل الخوادم الأحدث استخدام الأفضل. وتعرض علامة التبويب عندها “Old cipher”. ويحتاج Windows Server 2008 R2 أيضًا إلى تحديث Microsoft رقم KB3080079.
- **إغلاق علامة تبويب كان قد يقطع عملية نسخ** ([#527](https://github.com/adramelech/MyXterm/pull/527))، أصلحه @bolausson. إذا انتهت الصدفة والملفات ما زالت تُنسخ، كانت علامة التبويب تُغلق دون سؤال. الآن تسأل.
- **ألوان مقروءة** ([#530](https://github.com/adramelech/MyXterm/pull/530)). النص على خلفية ملونة، كما في Midnight Commander أو htop، مقروء في كل أنظمة الألوان.

## لم يُختبر بعد

- جُرّب إصلاح RDP مع Windows Server 2022 مقصور على خوارزميات 2012 R2، لا مع خادم 2012 R2 أو 2008 R2 حقيقي.
- جُرّب استبدال الشهادة يدويًا مع FTPS وسطح المكتب البعيد، لا مع RD Gateway أو S3.
- جُرّب ارتفاع قائمة النقل والقائمة المضغوطة والنسخ من الرسائل والسؤال قبل الإغلاق يدويًا على Windows 11 فقط.

## إلى أن يصدر الإصدار التالي

هل يقطع خادم Windows قديم الاتصال اليوم؟ اضغط “Open in system client” في علامة تبويب سطح المكتب البعيد: عندها يتصل برنامج نظامك. وإذا تغيّرت شهادة، فقارن البصمة أولًا. تذكر البطاقة السطر الذي يجب حذفه من `cert_pins.txt`.

هل سطح المكتب البعيد في MyXterm جديد عليك؟ اقرأ عن [RDP على Mac](/articles/free-rdp-client-mac) أو [عبر RD Gateway](/articles/rd-gateway-client-mac-windows-linux). وعن الملفات، اقرأ [SFTP بجانب الطرفية](/articles/sftp-side-panel-ssh-terminal).

هل ما زال لديك خادم Windows Server 2012 R2 حقيقي؟ أخبرنا بالنتيجة في [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) أو [افتح issue](https://github.com/adramelech/MyXterm/issues). ونصلح الأمور عادةً خلال ساعات إلى أيام.
