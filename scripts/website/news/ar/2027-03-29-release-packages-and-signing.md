---
title: حزم الإصدار لكل نظام تشغيل، وأيها موقّع
slug: release-packages-and-signing
publish: 2027-03-29
summary: تشغيل واحد لسير الإصدار يبني حزمًا لـ macOS وWindows وLinux. تطبيق Mac موقّع وموثّق من Apple؛ أما Windows وLinux فلا بعد. ماذا يعني ذلك، وما الخطة.
source: 0a95ac7cd203
---

منذ 28 نوفمبر 2026 ينتج سير الإصدار في MyXterm حزمًا قابلة للتثبيت فعلًا، وليس ملفات zip فقط ([503740a](https://github.com/adramelech/MyXterm/commit/503740a)). ومنه خرج أول إصدار مرشح، [v0.1.0-rc.1](https://github.com/adramelech/MyXterm/releases/tag/v0.1.0-rc.1)، في 3 ديسمبر 2026. يصف هذا المنشور الحالة في ذلك اليوم.

## ما الذي يُبنى

من تشغيل واحد لـ `release-build.yml`، باستخدام ملف التعريف `release` مع تحسين كامل وقت الربط:

| نظام التشغيل | الملفات |
|---|---|
| Linux x86_64 | `.tar.gz` و`.deb` و`.rpm` وAppImage |
| macOS Apple silicon | `.zip` و`.dmg` (تطبيق MyXterm.app مع رابط إلى Applications) |
| Windows x86_64 | `.zip` و`.msi` (تثبيت لكل جهاز مع إدخال في قائمة Start) وملف `.msix` لمتجر Microsoft |

يغطي ملف `SHA256SUMS` واحد جميعها. وعلى Linux يوجد إدخال سطح مكتب وبيانات AppStream، وتعلن النافذة المعرّف `org.myxterm.MyXterm` ليجمعها شريط التطبيقات مع مشغّلها ([d2ab4b7](https://github.com/adramelech/MyXterm/commit/d2ab4b7)). أدوات التحزيم مثبّتة على إصدارات محددة، وتُفحص أداة AppImage ووقت تشغيلها مقابل مجاميع SHA-256 المسجلة قبل الاستخدام.

يختبر السير ما يبنيه: بيانات الحزم، وAppImage، وملف `.dmg` بعد تركيبه، وتثبيت MSI وتشغيله وإزالته. ومنذ 3 ديسمبر تُشغَّل كل حزمة Linux مرة واحدة أيضًا، بعد أن تعطلت الحزم المحمولة عند البدء أثناء اختبار الإصدار المرشح ([#107](https://github.com/adramelech/MyXterm/pull/107)).

ينتهي دفع وسم `v*` بإصدار تمهيدي **مسودة** يبقى خاصًا حتى يُراجَع وينشر يدويًا. وكل دمج في الفرع الرئيسي ينتج أيضًا بنية معاينة، موسومة بأنها بنية اختبار.

## ما الموقّع

- **macOS: موقّع وموثّق من Apple.** منذ البنية 0bbbf8d في 3 ديسمبر 2026 يُوقَّع التطبيق وملف `.dmg` بمعرّف Developer ID الخاص بالمشروع ويوثّقهما Apple، مع إرفاق التذكرة ([#98](https://github.com/adramelech/MyXterm/pull/98)، [الخبر](/news/mac-signed-and-notarized)). والنقر المزدوج يفتح التطبيق.
- **Windows: ليس بعد.** رفضت SignPath Foundation، التي توقّع المشاريع مفتوحة المصدر مجانًا، الطلب المقدَّم في 28 نوفمبر 2026: لم يكن للمشروع ظهور علني كافٍ بعد. وسنقدّم الطلب مجددًا. وفي الأثناء يعرض SmartScreen عبارة "Unknown publisher". MyXterm متوفر في [Microsoft Store](https://apps.microsoft.com/detail/9P17PJMVCL8P): توقّع Microsoft ما يوزّعه المتجر، فلا يظهر تحذير عند التثبيت منه.
- **Linux: ليس بعد.** الحزم غير موقّعة بـ GPG. ومستودعات apt وdnf الموقّعة وFlathub ممكنة لاحقًا.
- **إشعارات التحديث: موقّعة.** الملف الذي يقرؤه التطبيق ليعرف الإصدارات الجديدة، `latest.json`، موقّع بمفتاح إصدار المشروع، ويتحقق التطبيق من هذا التوقيع ([#94](https://github.com/adramelech/MyXterm/pull/94)). وRC1 هو أول إصدار يتضمنه.

الخطة وحالتها في [SIGNING.md](https://github.com/adramelech/MyXterm/blob/main/docs/release/SIGNING.md).

## إلى أن يحدث ذلك

تحقق من كل ملف تنزّله مقابل `SHA256SUMS`. وعلى Windows لا بأس بالنقر على "مزيد من المعلومات" (More info) › "تشغيل على أي حال" (Run anyway) لملف تحققت من مجموعه الاختباري. لا تعطّل SmartScreen أو Gatekeeper لتشغيل MyXterm.
