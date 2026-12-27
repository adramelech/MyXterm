---
title: Remote Desktop Gateway وعدة شاشات في MyXterm 1.0
slug: rd-gateway-and-several-monitors
publish: 2026-12-27
kind: announcement
summary: يصل MyXterm 1.0 إلى أسطح مكتب Windows عبر Remote Desktop Gateway ويبسط أحدها على كل شاشاتك، مجانًا ومفتوح المصدر.
source: 27aa0b5e426b
---

وظيفتان يطلبهما أولًا من يعملون على أسطح مكتب Windows صارتا في [MyXterm 1.0.0](/docs/changelog#v1.0.0): اتصال RDP عبر **Remote Desktop Gateway**، و**سطح مكتب بعيد واحد على عدة شاشات**. وكلتاهما مجانية، مثل كل ما في MyXterm.

## عبر بوابة، من دون VPN

لا تتيح كثير من الشركات الوصول إلى حاسوب داخل شبكتها إلا عبر بوابة على المنفذ 443. حرّر جلسة RDP، وعلّم **Through a Remote Desktop Gateway** واكتب عنوانها. يُفتح سطح المكتب في علامة تبويب إلى جانب جلسات SSH، على macOS وWindows وLinux.

- تسجيل دخول واحد للبوابة والحاسوب، أو واحد لكل منهما. ولا تُرسل كلمة المرور إلا بعد فحص شهادة الجهة المقصودة بها.
- يسمّي الشريط فوق سطح المكتب الطريق، البوابة › الحاسوب، ويذكر ما تمنعه البوابة.
- إذا فشل شيء، تقرأ هل كانت البوابة أم الحاسوب، ولماذا.
- يملأ الاستيراد من ملفات `.rdp` وRemote Desktop Connection Manager وmRemoteNG وRemmina بيانات البوابة.

![سطح مكتب Windows Server 2022 في علامة تبويب في MyXterm؛ ويظهر في الشريط فوقه gateway.example.net › anna@app-01.example.net وفيه الزر Use monitors.](/assets/remote/rdp-gateway-strip-1-0.png)

[خطوة بخطوة، مع ما تطلبه من المسؤول والأخطاء الشائعة](/articles/rd-gateway-client-mac-windows-linux).

## سطح مكتب واحد على كل شاشاتك

على Mac أو Windows PC، اضغط **Use monitors** فوق سطح مكتب متصل. تحصل كل شاشة على نافذة بملء الشاشة. ويرى Windows البعيد شاشات حقيقية، لكل منها تحجيمها، فتملأ النافذة المكبّرة واحدة منها لا كلها.

![سطح مكتب Windows Server 2022 واحد على شاشتين: Notepad على اليسرى، وFile Explorer على اليمنى، وكل منهما تحت شريط من MyXterm يسمّي البوابة والحاسوب.](/assets/remote/rdp-two-monitors-1-0.png)

يمكنك اختيار شاشات معيّنة وإبقاء الأخريات لبرامجك. و**Back to one window** وإغلاق نافذة وفصل شاشة لا تقطع اتصالك أبدًا.

[كيف تستخدمه، مع التحجيم والحدود](/articles/rdp-multiple-monitors-mac-windows).

## من لديه الأمران أيضًا

قرأنا في 26 ديسمبر 2026 صفحات 16 برنامجًا، وصفحات برامج أصغر مفتوحة المصدر. في MobaXterm الأمران، على Windows. وفي Royal TS وRemote Desktop Manager الأمران وهما ليسا مفتوحَي المصدر. وفي Remmina الأمران على Linux. MyXterm هو البرنامج المجاني المفتوح المصدر الوحيد الذي وجدناه يقوم بالأمرين بنفسه، في نوافذه الخاصة، على macOS وعلى Windows، إلى جانب SSH وSFTP وVNC. ويبيّن [الجدول مع مصدر لكل سطر](/articles/rd-gateway-client-mac-windows-linux#compare) من يملك ماذا. وإن فاتنا برنامج، فأخبرنا لنضيفه.

## ما الذي لا يعمل بعد

- يجب أن تقبل البوابة اسم مستخدم وكلمة مرور. أما Microsoft Entra ID وعامل ثانٍ والبطاقة الذكية وKerberos فلا تعمل هناك؛ استخدم تطبيق Microsoft لها.
- جرّبنا بوابة حقيقية واحدة، Windows Server 2022، من Mac ومن Windows 11. ولم تُختبر حسابات النطاق ولا بوابات أخرى.
- تعمل عدة شاشات على macOS وWindows، لا على Linux. جرّبناها على Windows 11، بشاشتين عبر تلك البوابة؛ وعلى macOS لها اختبارات آلية فقط. ويجب أن يكون الحاسوب البعيد Windows 8.1 أو Windows Server 2012 R2 أو أحدث.

MyXterm 1.0.0 متاح في [صفحة التنزيل](/download). هل تتصرف بوابتك بشكل مختلف؟ اكتب في [GitHub Discussions](https://github.com/adramelech/MyXterm/discussions) أو [افتح issue](https://github.com/adramelech/MyXterm/issues) مع النص الموجود تحت Details، من دون أسماء وعناوين. ونصلح الأمور عادةً خلال ساعات إلى أيام.
