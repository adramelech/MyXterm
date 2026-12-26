---
title: "هل يوجد MobaXterm لنظام Linux؟ MyXterm 0.1.0 على Linux"
slug: linux-what-works
publish: 2026-12-09
kind: announcement
summary: MobaXterm يعمل على Windows فقط. أما MyXterm 0.1.0 فعميل SSH مجاني مع SFTP لنظام Linux: .deb و.rpm وAppImage وWayland وX11 وسلسلة المفاتيح.
image: assets/os/linux-hosts-dark.png
image_alt: صفحة Hosts على Linux مع جلسات محفوظة موسومة بـ PROD وSTG وLAB، بالمظهر الداكن.
image_caption: Linux، 6 ديسمبر 2026. مضيفات تجريبية على عناوين مخصصة للتوثيق.
source: ea9e70f42dea
---

MobaXterm برنامج لنظام Windows، فلا يوجد MobaXterm لنظام Linux. MyXterm بديل مجاني ومفتوح المصدر: عميل SSH مع مستعرض SFTP، ويعمل الإصدار 0.1.0 على أسطح مكتب Linux بمعمارية x64 تحت Wayland أو X11 مع تعريف Vulkan. إليك ما يعمل، وكيف تثبّته، وما لم يُختبر بعد. التفاصيل، من قواعد النوافذ إلى المجموعة `dialout`، في الدليل الجديد [MyXterm على Linux](/articles/myxterm-on-linux).

## التثبيت

- **Debian وUbuntu وMint وPop!_OS:** `sudo apt install ./myxterm_<ver>_amd64.deb`. أبقِ `./` ليستخدم apt الملف المحلي.
- **Fedora وRHEL والمتوافقة معه، وopenSUSE:** `sudo dnf install ./myxterm-<ver>-1.x86_64.rpm`، أو `sudo zypper install` مع الملف نفسه.
- **في أي مكان آخر:** AppImage (يحتاج إلى FUSE، أو إلى `--appimage-extract-and-run`) أو الملف المحمول `.tar.gz` الذي يحتفظ ببياناته في مجلد بجوار البرنامج.

الحزم غير موقّعة بـ GPG بعد؛ تحقق منها بالأمر `sha256sum -c SHA256SUMS --ignore-missing`. كل الملفات في [صفحة التنزيل](/download-linux).

كل ليلة يثبّت CI الحزم ويشغّلها ويرقّيها ويزيلها في حاويات جديدة: حزمة `.deb` على Ubuntu 22.04 و24.04 و26.04 وDebian 12، وحزمة `.rpm` على Rocky Linux 9 وAlmaLinux 9 وFedora، وAppImage على Ubuntu 24.04. ويدويًا، عمل MyXterm على سطح مكتب GNOME في Ubuntu 26.04 تحت Wayland وX11.

## ما يعمل

- **SSH** عبر OpenSSH الخاص بنظامك افتراضيًا، فيعمل `~/.ssh/config` ووكيلك ومفاتيحك كما في الطرفية. وتُسرد المضيفات الموجودة في `~/.ssh/config` في الشريط الجانبي. ويمكن اختيار المحرك المدمج لكل جلسة.
- **الملفات وCommander:** SFTP على الاتصال نفسه، ونسخ بلوحتين بين حاسوبك والخادم.
- **كلمات المرور** في Secret Service: GNOME Keyring أو KWallet أو KeePassXC. وإن لم يوجد أحدها يقول MyXterm ذلك ولا يرجع إلى ملف أبدًا.
- **وحدات التحكم التسلسلية:** أضف نفسك إلى المجموعة `dialout` (`uucp` على Arch) مرة واحدة وسجّل الدخول من جديد.
- **سطح المكتب البعيد** في علامة تبويب (ما زال تجريبيًا)، مع خوادم xrdp وWindows؛ أو Remmina أو FreeRDP إن فضّلت ذلك. ويُفتح VNC في vncviewer أو Remmina؛ وعلامة تبويب VNC مدمجة في [خارطة الطريق](/roadmap).
- **الاختصارات** بـ Ctrl+Shift، كما في GNOME Terminal.

هذه اللقطات من سطح مكتب Linux في 6 ديسمبر، مع SSH إلى الحاسوب نفسه:

![علامة تبويب مقسّمة إلى جزأين للطرفية](/assets/os/linux-terminal-split-dark.png)

## القيود المعروفة

- x64 فقط، ولا توقيعات GPG ولا مستودع apt أو dnf بعد.
- فحص Wayland أقل من فحص X11، ولم تُفحص أسطح مكتب غير GNOME يدويًا.
- لا تستطيع علامة تبويب سطح المكتب البعيد الاتصال بـ GNOME Remote Desktop بعد؛ وتمرير X11 جزئي.
- لم يُختبر على Linux المنفذ التسلسلي بمحوّل حقيقي، ولا طرائق الإدخال مثل IBus وfcitx5.

## أخبرنا

هل تستخدم توزيعة أو سطح مكتب آخر؟ أخبرنا كيف سار الأمر. ابدأ [نقاشًا في GitHub](https://github.com/adramelech/MyXterm/discussions) أو افتح [Issue](https://github.com/adramelech/MyXterm/issues)؛ تصدر معظم الإصلاحات خلال ساعات إلى أيام.
