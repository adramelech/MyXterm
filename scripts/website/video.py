"""The overview video on the home page: one YouTube video for each language of the site (WEB-101).

The template (website/index.html) holds `<!-- i18n:video:begin --><!-- i18n:video:end -->`; i18n.py fills it with
`block(code)`: a cover from our own server that links to the video, and its schema.org VideoObject. assets/video.js puts
YouTube's player in place of the cover after a click, so a visitor who doesn't press play sends nothing to YouTube.
Without JavaScript the cover is a plain link.

Titles and descriptions are those of the videos on YouTube. For a new cut: upload it, change its row here, and give the
cover a new file name (pictures are cached for a week).
"""
from __future__ import annotations

import html
import json

BASE = "https://myxterm.org"
COVER = "/assets/video/overview-1-0-{code}.webp"  # 1120 x 630

# code: (YouTube id, seconds, uploaded, title, description)
VIDEOS = {
    'en': ('7qKGsB2wcsg', 360, "2026-12-27T08:35:31-08:00",
        'Free MobaXterm alternative for Mac, Windows & Linux: all features of MyXterm 1.0 (SSH, SFTP, RDP)',
        'MyXterm is a free, open-source SSH client and connection manager for macOS, Windows and Linux. This video shows everything it can do in six minutes: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh and serial, command history and search, tmux windows as tabs, web pages of devices, a Windows shell as administrator, Docker, Kubernetes, Proxmox and network tools, all in one window.'),
    'ru': ('uyqQMqJPkV4', 404, "2026-12-27T08:43:17-08:00",
        'Бесплатный аналог MobaXterm для Mac, Windows и Linux: все функции MyXterm 1.0 (SSH, SFTP, RDP)',
        'MyXterm: бесплатный SSH-клиент и менеджер подключений с открытым кодом для macOS, Windows и Linux. В этом видео за шесть с половиной минут показано всё, что он умеет: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh и последовательный порт, история команд и поиск, окна tmux как вкладки, веб-страницы устройств, консоль Windows от имени администратора, Docker, Kubernetes, Proxmox и сетевые инструменты. Всё в одном окне.'),
    'de': ('HNlwsrYwrFk', 410, "2026-12-27T08:47:15-08:00",
        'Kostenlose MobaXterm-Alternative für Mac, Windows, Linux: alles in MyXterm 1.0 (SSH, SFTP, RDP)',
        'MyXterm ist ein kostenloser Open-Source-SSH-Client und Verbindungsmanager für macOS, Windows und Linux. Dieses Video zeigt in rund sieben Minuten alles, was er kann: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh und seriell, Befehlsverlauf und Suche, tmux-Fenster als Tabs, Webseiten von Geräten, eine Windows-Shell als Administrator, Docker, Kubernetes, Proxmox und Netzwerkwerkzeuge, alles in einem Fenster.'),
    'es': ('xzofKZrJSqE', 395, "2026-12-27T08:49:32-08:00",
        'Alternativa gratis a MobaXterm para Mac, Windows y Linux: todo MyXterm 1.0 (SSH, SFTP, RDP)',
        'MyXterm es un cliente SSH y gestor de conexiones gratuito y de código abierto para macOS, Windows y Linux. Este video muestra en unos siete minutos todo lo que hace: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh y serie, historial de comandos y búsqueda, ventanas de tmux como pestañas, páginas web de los equipos, consola de Windows como administrador, Docker, Kubernetes, Proxmox y herramientas de red, todo en una ventana.'),
    'fr': ('a0dNQko2QQo', 365, "2026-12-27T08:52:59-08:00",
        'Alternative gratuite à MobaXterm pour Mac, Windows, Linux : tout MyXterm 1.0 (SSH, SFTP, RDP)',
        "MyXterm est un client SSH et gestionnaire de connexions gratuit et open source pour macOS, Windows et Linux. Cette vidéo montre en six minutes environ tout ce qu'il sait faire : SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh et série, historique des commandes et recherche, fenêtres tmux en onglets, pages web des appareils, console Windows en administrateur, Docker, Kubernetes, Proxmox et outils réseau, le tout dans une seule fenêtre."),
    'uk': ('V-loErikbD0', 419, "2026-12-27T08:56:45-08:00",
        'Безкоштовний аналог MobaXterm для Mac, Windows і Linux: усі функції MyXterm 1.0 (SSH, SFTP, RDP)',
        'MyXterm: безкоштовний SSH-клієнт і менеджер підключень із відкритим кодом для macOS, Windows та Linux. У цьому відео приблизно за сім хвилин показано все, що він уміє: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh і послідовний порт, історія команд і пошук, вікна tmux як вкладки, вебсторінки пристроїв, консоль Windows від імені адміністратора, Docker, Kubernetes, Proxmox і мережеві інструменти. Усе в одному вікні.'),
    'pt-BR': ('Z1PY0aWPlDM', 365, "2026-12-27T08:59:44-08:00",
        'Alternativa grátis ao MobaXterm para Mac, Windows e Linux: tudo do MyXterm 1.0 (SSH, SFTP, RDP)',
        'O MyXterm é um cliente SSH e gerenciador de conexões gratuito e de código aberto para macOS, Windows e Linux. Este vídeo mostra em cerca de seis minutos tudo o que ele faz: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh e serial, histórico de comandos e busca, janelas do tmux como abas, páginas web de equipamentos, terminal do Windows como administrador, Docker, Kubernetes, Proxmox e ferramentas de rede, tudo em uma janela.'),
    'zh-CN': ('9SAHjumo6T8', 409, "2026-12-27T09:03:12-08:00",
        'MobaXterm 免费开源替代品（Mac、Windows、Linux）：MyXterm 1.0 全部功能（SSH、SFTP、RDP）',
        'MyXterm 是一款免费开源的 SSH 客户端和连接管理器，支持 macOS、Windows 和 Linux。本视频用几分钟展示它的全部功能：SSH、SFTP、RDP、VNC、FTP、S3、Telnet、Mosh 和串口，命令历史与搜索，把 tmux 窗口变成标签页，设备网页，以管理员身份打开 Windows 命令行，Docker、Kubernetes、Proxmox 和网络工具，全部在一个窗口里。'),
    'he': ('kC00RZ5Hs70', 363, "2026-12-27T09:08:32-08:00",
        'חלופה חינמית ל-MobaXterm ל-Mac, Windows ו-Linux: כל מה שיש ב-MyXterm 1.0 (SSH, SFTP, RDP)',
        'MyXterm הוא לקוח SSH ומנהל חיבורים חינמי בקוד פתוח ל-macOS, Windows ו-Linux. הסרטון מראה בכמה דקות את כל מה שהוא יודע לעשות: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh וחיבור סריאלי, היסטוריית פקודות וחיפוש, חלונות tmux ככרטיסיות, דפי אינטרנט של מכשירים, טרמינל Windows כמנהל מערכת, Docker, Kubernetes, Proxmox וכלי רשת, הכול בחלון אחד.'),
    'ar': ('D0N91N_Gxdo', 455, "2026-12-27T09:11:01-08:00",
        'بديل MobaXterm مجاني لأنظمة Mac وWindows وLinux: كل ما في MyXterm 1.0 (SSH وSFTP وRDP)',
        'MyXterm عميل SSH ومدير اتصالات مجاني ومفتوح المصدر لأنظمة macOS وWindows وLinux. يعرض هذا الفيديو في بضع دقائق كل ما يستطيع فعله: SSH وSFTP وRDP وVNC وFTP وS3 وTelnet وMosh والمنفذ التسلسلي، وسجل الأوامر والبحث، ونوافذ tmux كتبويبات، وصفحات الويب للأجهزة، وطرفية Windows كمسؤول، وDocker وKubernetes وProxmox وأدوات الشبكة، وكل ذلك في نافذة واحدة.'),
    'ja': ('OaPiGK40TVY', 480, "2026-12-27T09:14:33-08:00",
        'MobaXterm の無料代替ソフト（Mac・Windows・Linux）：MyXterm 1.0 の全機能（SSH・SFTP・RDP）',
        'MyXterm は、macOS、Windows、Linux で動く無料・オープンソースの SSH クライアント兼接続マネージャーです。この動画では、できることのすべてを数分で紹介します。SSH、SFTP、RDP、VNC、FTP、S3、Telnet、Mosh、シリアル、コマンド履歴と検索、tmux ウィンドウのタブ表示、機器のウェブページ、Windows の管理者シェル、Docker、Kubernetes、Proxmox、ネットワークツールを、一つのウィンドウで使えます。'),
    'vi': ('oqWjMAgBhjk', 355, "2026-12-27T09:18:26-08:00",
        'Phần mềm miễn phí thay thế MobaXterm cho Mac, Windows, Linux: mọi tính năng của MyXterm 1.0',
        'MyXterm là trình khách SSH và trình quản lý kết nối miễn phí, mã nguồn mở cho macOS, Windows và Linux. Video này giới thiệu trong vài phút mọi thứ nó làm được: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh và cổng nối tiếp, lịch sử lệnh và tìm kiếm, cửa sổ tmux thành tab, trang web của thiết bị, terminal Windows với quyền quản trị, Docker, Kubernetes, Proxmox và công cụ mạng, tất cả trong một cửa sổ.'),
    'th': ('giKGgGC1W04', 399, "2026-12-27T09:23:50-08:00",
        'โปรแกรมฟรีใช้แทน MobaXterm บน Mac, Windows, Linux: ทุกฟีเจอร์ของ MyXterm 1.0',
        'MyXterm คือไคลเอนต์ SSH และตัวจัดการการเชื่อมต่อแบบฟรีและโอเพนซอร์ส สำหรับ macOS, Windows และ Linux วิดีโอนี้แสดงทุกอย่างที่โปรแกรมทำได้ในไม่กี่นาที: SSH, SFTP, RDP, VNC, FTP, S3, Telnet, Mosh และพอร์ตอนุกรม ประวัติคำสั่งและการค้นหา หน้าต่าง tmux เป็นแท็บ หน้าเว็บของอุปกรณ์ เชลล์ Windows ในฐานะผู้ดูแลระบบ Docker, Kubernetes, Proxmox และเครื่องมือเครือข่าย ทั้งหมดในหน้าต่างเดียว'),
}


def clock(seconds):
    return f"{seconds // 60}:{seconds % 60:02d}"


def block(code):
    if code not in VIDEOS:
        return ""
    vid, seconds, uploaded, title, description = VIDEOS[code]
    cover = COVER.format(code=code.lower())
    url = f"https://www.youtube.com/watch?v={vid}"
    data = {"@context": "https://schema.org", "@type": "VideoObject", "name": title, "description": description,
            "thumbnailUrl": BASE + cover, "uploadDate": uploaded, "duration": f"PT{seconds // 60}M{seconds % 60}S",
            "embedUrl": f"https://www.youtube-nocookie.com/embed/{vid}", "url": url, "inLanguage": code,
            "publisher": {"@id": BASE + "/#org"}}
    ld = json.dumps(data, ensure_ascii=False, separators=(", ", ": ")).replace("</", "<\\/")
    return (f'<a class="video-cover" href="{url}" data-video="{vid}" rel="noopener">'
            f'<img src="{cover}" width="1120" height="630" loading="lazy" decoding="async" alt="{html.escape(title)}">'
            '<span class="video-play" aria-hidden="true"><svg viewBox="0 0 24 24" width="36" height="36" focusable="false">'
            '<path fill="currentColor" d="M8 5v14l11-7z"/></svg></span>'
            f'<span class="video-time" dir="ltr">{clock(seconds)}</span></a>'
            f'<script type="application/ld+json">{ld}</script>')
