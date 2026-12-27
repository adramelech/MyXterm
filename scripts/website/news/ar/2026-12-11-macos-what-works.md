---
title: "هل يوجد MobaXterm لنظام Mac؟ MyXterm 0.1.0 على macOS"
slug: macos-what-works
publish: 2026-12-11
kind: announcement
summary: MobaXterm يعمل على Windows فقط. أما MyXterm 0.1.0 فعميل SSH مجاني مع SFTP لنظام Mac: ملف .dmg موثّق أو Homebrew، و~/.ssh/config، وKeychain، وRDP في علامة تبويب.
image: assets/shots1120/hosts-dark.png
image_alt: صفحة Hosts على Mac مع جلسات محفوظة موسومة بـ PROD وSTG وLAB، بالمظهر الداكن.
image_caption: macOS، 6 ديسمبر 2026. مضيفات تجريبية على عناوين مخصصة للتوثيق.
source: 66bd67618f6b
---

MobaXterm برنامج لنظام Windows، فلا يوجد MobaXterm لنظام Mac. MyXterm بديل مجاني ومفتوح المصدر: عميل SSH مع مستعرض SFTP، طُوّر على Mac. يعمل الإصدار 0.1.0 على أجهزة Mac بمعالج Apple silicon، وبحزمة منفصلة على أجهزة Mac بمعالج Intel. إليك ما يعمل، وكيف تثبّته، وما لم يُختبر بعد. التفاصيل، من Gatekeeper إلى أسماء الأجهزة التسلسلية، في الدليل الجديد [MyXterm على macOS](/articles/myxterm-on-macos).

## التثبيت

- **Homebrew:** `brew install --cask adramelech/tap/myxterm`، و`brew upgrade --cask myxterm` للتحديث.
- **صورة القرص:** ملف `.dmg` من [صفحة التنزيل](/download-macos)؛ اسحب MyXterm إلى Applications. وهناك أيضًا ملف `.zip` يضم التطبيق نفسه.

التطبيق موقّع بمعرّف Developer ID وموثّق من Apple، فلا يسأل macOS سوى مرة واحدة هل تريد فتح تطبيق نُزّل من الإنترنت. ويمكنك مع ذلك فحص الملف بالأمر `shasum -a 256` ومقارنته بالملف `SHA256SUMS`.

## ما يعمل

- **SSH** عبر OpenSSH الخاص بنظامك افتراضيًا، فيعمل `~/.ssh/config` ووكيلك ومفاتيحك كما في Terminal. وتُسرد المضيفات الموجودة في `~/.ssh/config` في الشريط الجانبي. ويمكن اختيار المحرك المدمج لكل جلسة.
- **الملفات وCommander:** SFTP بجوار الطرفية على الاتصال نفسه، ونسخ بلوحتين بين جهاز Mac والخادم.
- **كلمات المرور** في سلسلة مفاتيح تسجيل الدخول لديك، لا تُزامن مع iCloud ولا تُحفظ في ملف أبدًا. ويكون Secure Keyboard Entry مفعّلًا ما دام حقل كلمة المرور يملك لوحة المفاتيح.
- **الاختصارات** بـ ⌘، وشريط قوائم أصلي، وOption بوصفه Meta عندما تريد.
- **سطح المكتب البعيد** في علامة تبويب (ما زال تجريبيًا)، فيكون سطح مكتب خادم Windows بجوار جلسات SSH. ويُفتح VNC في مشاركة الشاشة (Screen Sharing)؛ وعلامة تبويب VNC مدمجة في [خارطة الطريق](/roadmap).
- **وحدات التحكم التسلسلية** على أجهزة `/dev/cu.*`، وتمرير X11 مع XQuartz.

هذه اللقطات من macOS في 6 ديسمبر، متصلًا بأجهزة مختبر المشروع:

![سطح مكتب Windows 11 عبر سطح المكتب البعيد في علامة تبويب MyXterm](/assets/remote/rdp-windows-1-0.png)

## القيود المعروفة

- لم تُشغَّل حزمة Intel إلا في CI ولم تُجرَّب يدويًا، ولم يُختبر شيء على macOS قبل الإصدار 26.
- تمرير X11 جزئي، ولا تستطيع علامة تبويب سطح المكتب البعيد الاتصال بـ GNOME Remote Desktop بعد.
- لا يُحفظ تكبير الطرفية بعد إعادة التشغيل.
- اختُبر المنفذ التسلسلي على زوج منافذ افتراضي، لا بمحوّل USB حقيقي.

## أخبرنا

هل لاحظت شيئًا غريبًا على جهاز Mac لديك؟ ابدأ [نقاشًا في GitHub](https://github.com/adramelech/MyXterm/discussions) أو افتح [Issue](https://github.com/adramelech/MyXterm/issues). تصدر معظم الإصلاحات خلال ساعات إلى أيام.
