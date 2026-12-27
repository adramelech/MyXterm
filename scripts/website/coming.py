"""The notice on every page while the site already describes a release that isn't out yet.

NEXT = (version, day) shows it; NEXT = None (the usual state) builds the pages without it. The pages are read
without the notice and written with it, so it never reaches the translation catalogs. While NEXT is set,
release.RELEASE stays the version people can download, and the news post of the coming release leads to its
release notes. Standard library only.

ENGLISH_UI says, on the pages of a language the program doesn't speak yet, that the menus named there are in English in
the program. Take a language out when the release people can download has it.
"""
import datetime
import re

NEXT = None

_BLOCK = re.compile(r"\n      <!-- coming:begin -->.*?<!-- coming:end -->", re.S)
_START = re.compile(r'<main id="main"[^>]*>\n    <div class="wrap">')

TEXT = {
    "en": "MyXterm {next} is planned for {day}. These pages already describe it. Until then you can download {now}, which doesn't have everything shown here.",
    "de": "MyXterm {next} ist für den {day} geplant. Diese Seiten beschreiben es bereits. Bis dahin gibt es {now} zum Herunterladen; darin fehlt noch einiges von dem, was hier steht.",
    "es": "MyXterm {next} está previsto para el {day}. Estas páginas ya lo describen. Hasta entonces se puede descargar {now}, que no tiene todo lo que se muestra aquí.",
    "fr": "MyXterm {next} est prévu pour le {day}. Ces pages le décrivent déjà. D’ici là, vous pouvez télécharger {now}, qui n’a pas encore tout ce qui est présenté ici.",
    "pt-BR": "O MyXterm {next} está previsto para {day}. Estas páginas já o descrevem. Até lá, você pode baixar a {now}, que ainda não tem tudo o que aparece aqui.",
    "ru": "Выпуск MyXterm {next} запланирован на {day}. Эти страницы уже описывают его. До этого можно скачать {now}: в ней есть ещё не всё, о чём здесь написано.",
    "uk": "Випуск MyXterm {next} заплановано на {day}. Ці сторінки вже описують його. До того можна завантажити {now}: у ній є ще не все, про що тут написано.",
    "zh-CN": "MyXterm {next} 计划于 {day} 发布。本站页面已按该版本撰写。在此之前可下载 {now}，其中尚不包含此处介绍的全部功能。",
    "he": "MyXterm {next} מתוכננת ל־{day}. הדפים כאן כבר מתארים אותה. עד אז אפשר להוריד את {now}, שעדיין אין בה את כל מה שמוצג כאן.",
    "ja": "MyXterm {next} は {day} に公開予定です。このサイトの各ページはすでにそのバージョンを説明しています。それまでは {now} をダウンロードできますが、ここで紹介する機能のすべてはまだ含まれていません。",
    "th": "MyXterm {next} มีกำหนดออกในวันที่ {day} หน้าเหล่านี้อธิบายรุ่นนั้นแล้ว ก่อนถึงวันนั้นคุณดาวน์โหลด {now} ได้ ซึ่งยังไม่มีทุกอย่างที่แสดงไว้ที่นี่",
    "vi": "MyXterm {next} dự kiến ra mắt ngày {day}. Các trang này đã mô tả phiên bản đó. Trong lúc chờ, bạn có thể tải {now}, bản này chưa có đủ mọi thứ được giới thiệu ở đây.",
    "ar": "من المقرر إصدار MyXterm {next} في {day}. هذه الصفحات تصفه بالفعل. حتى ذلك الحين يمكنك تنزيل {now}، وهو لا يحتوي بعد على كل ما يظهر هنا.",
}
MONTH12 = {"en": "{d} December {y}", "de": "{d}. Dezember {y}", "es": "{d} de diciembre de {y}", "fr": "{d} décembre {y}",
           "pt-BR": "{d} de dezembro de {y}", "ru": "{d} декабря {y} года", "uk": "{d} грудня {y} року",
           "zh-CN": "{y} 年 12 月 {d} 日", "he": "{d} בדצמבר {y}", "ar": "{d} ديسمبر {y}",
           "ja": "{y}年12月{d}日", "th": "{d} ธันวาคม {y}", "vi": "{d} tháng 12, {y}"}
ENGLISH_UI = {
    "ja": "MyXterm {now} のメニューとボタンは英語で表示されます。このページでは分かりやすいように日本語の名称で書いています。",
    "th": "เมนูและปุ่มใน MyXterm {now} แสดงเป็นภาษาอังกฤษ หน้านี้ใช้ชื่อภาษาไทยเพื่อให้อ่านเข้าใจง่าย",
    "vi": "Menu và nút trong MyXterm {now} hiển thị bằng tiếng Anh. Trang này dùng tên tiếng Việt cho dễ đọc.",
}


def strip(page):
    return _BLOCK.sub("", page)


def add(page, code, now):
    """The page (without a notice) with the notice in language `code`; `now` = the version to download today."""
    if not NEXT:
        text = ENGLISH_UI.get(code)
        return _put(page, text.format(now=now.removeprefix("v"))) if text else page
    version, day = NEXT
    d = datetime.date.fromisoformat(day)
    if d.month != 12:
        raise ValueError("coming.py knows the word for December only: add the month of NEXT")
    text = TEXT[code].format(next=version, day=MONTH12[code].format(d=d.day, y=d.year), now=now.removeprefix("v"))
    return _put(page, text)


def _put(page, text):
    block = f'\n      <!-- coming:begin --><p class="i18n-note" role="note">{text}</p><!-- coming:end -->'
    return _START.sub(lambda m: m.group(0) + block, page, count=1)


def redirects(folders):
    """The coming release's news post isn't there yet: its address leads to the release notes for now (302)."""
    if not NEXT:
        return []
    slug = "myxterm-" + NEXT[0].replace(".", "-")
    return [f"{p}/news/{slug} {p}/docs/changelog 302" for p in [""] + [f"/{f}" for f in folders]]
