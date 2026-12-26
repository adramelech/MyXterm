//! The pictures of the website: the scenes of `picture_tests`, with made-up hosts on documentation addresses. A scene
//! is the program's own views with the state a user's work would leave in them; nothing connects anywhere.
//!
//! ```sh
//! MYXTERM_PICTURES=/some/folder cargo nextest run -p myxterm-desktop --features agents \
//!     --run-ignored only -E 'test(picture_tests::site::draw)'
//! ```
//! The variables are those of `picture_tests`; `MYXTERM_PICTURE_ONLY=monitor,hosts` draws only these scenes.
//! `background-own` needs `MYXTERM_PICTURE_BACKGROUND=<picture file>`.

use super::sidebar_history::Side;
use super::*;
use crate::file_conn::Conn;
use crate::term_picture::{Choice, Fit, Strength};
use futures::future::BoxFuture;
use gpui::{Keystroke, WindowHandle};
use myxterm_files::{Channels, CommandOutput, Event, FileEntry, OpenError, SftpIo, Verified};
use myxterm_sessions::Op;
use std::path::{Path, PathBuf};
use std::time::Duration;

type Scene = fn(&mut Stage);

const SCENES: &[(&str, Scene)] = &[
    ("workstation", workstation),
    ("background-off", |s| {
        s.ws(|ws, w, cx| {
            tab(ws, &[("web-02", WEB_02)], Layout::Columns, w, cx);
        });
        watch(s, "web-02");
    }),
    ("background", background),
    ("background-own", background_own),
    ("background-split", background_split),
    ("background-settings", background_settings),
    ("monitor", monitor),
    ("snippets", snippets),
    ("ftp", ftp),
    ("transfers", transfers),
    ("transfers-paused", transfers_paused),
    ("preview", preview),
    ("import", import),
    ("import-menu", import_menu),
    ("import-start", import_start),
    ("compare", compare),
    ("settings", |s| s.ws(|ws, w, cx| ws.open_settings(w, cx))),
    ("shortcuts", |s| s.ws(|ws, w, cx| ws.open_keys_page(w, cx))),
    ("containers", containers),
    ("tmux", tmux),
    ("split-prod", split_prod),
    ("highlight", highlight),
    ("highlight-rules", highlight_rules),
    ("copy-mode", copy_mode),
    ("compose", compose),
    #[cfg(feature = "agents")]
    ("agent-approval", agent_approval),
    ("hosts", hosts),
];

/// The saved sessions of all scenes: name, folder, host, user, environment, icon.
const HOSTS: &[(&str, &str, &str, &str, &str, &str)] = &[
    (
        "sw-core-01",
        "Network",
        "192.0.2.11",
        "netops",
        "prod",
        "switch",
    ),
    (
        "sw-core-02",
        "Network",
        "192.0.2.12",
        "netops",
        "prod",
        "switch",
    ),
    (
        "fw-edge-01",
        "Network",
        "192.0.2.1",
        "admin",
        "prod",
        "firewall",
    ),
    (
        "rtr-wan-01",
        "Network",
        "192.0.2.254",
        "netops",
        "",
        "router",
    ),
    (
        "web-01",
        "Servers",
        "web-01.example.com",
        "netops",
        "prod",
        "server",
    ),
    (
        "web-02",
        "Servers",
        "web-02.example.com",
        "netops",
        "",
        "server",
    ),
    (
        "web-stg-01",
        "Servers",
        "web-stg-01.example.com",
        "netops",
        "staging",
        "server",
    ),
    (
        "db-01",
        "Servers",
        "db-01.example.com",
        "admin",
        "prod",
        "database",
    ),
    (
        "cache-01",
        "Servers",
        "cache-01.example.com",
        "netops",
        "",
        "server",
    ),
    (
        "lb-01",
        "Servers",
        "198.51.100.10",
        "netops",
        "staging",
        "load-balancer",
    ),
    (
        "docker-01",
        "Lab",
        "docker-01.example.com",
        "netops",
        "lab",
        "container",
    ),
    (
        "pve-01",
        "Lab",
        "203.0.113.20",
        "admin",
        "lab",
        "hypervisor",
    ),
    ("nas-01", "Lab", "203.0.113.30", "admin", "", "storage"),
];

#[test]
#[ignore = "draws pictures into MYXTERM_PICTURES"]
fn draw() {
    super::hosts_ui_tests::in_profile_with(
        "workspace::picture_tests::site::draw_child",
        &[("MYXTERM_DEMO", "1")],
    );
}

#[test]
#[ignore = "started by draw"]
fn draw_child() {
    super::hosts_ui_tests::profile(0);
    let only = std::env::var("MYXTERM_PICTURE_ONLY").unwrap_or_default();
    let wanted = |name: &str| only.is_empty() || only.split(',').any(|o| o == name);
    for (name, scene) in SCENES.iter().filter(|(n, _)| wanted(n)) {
        let mut stage = Stage::new();
        stage.ws(|ws, _, _| fill_store(ws, HOSTS));
        scene(&mut stage);
        stage.shot(name);
    }
}

/// One window of the program, drawn into memory.
struct Stage {
    cx: HeadlessAppContext,
    window: WindowHandle<Workspace>,
}

impl Stage {
    fn new() -> Stage {
        own_rules::apply(&[]);
        // The demonstration's store of the scene before, with its backup.
        let old = std::env::temp_dir().join(format!("myxterm-demo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(old);
        let (cx, window) = super::open_headless();
        let mut stage = Stage { cx, window };
        stage.ws(|_, w, _| w.activate_window());
        stage
    }

    fn ws<R>(
        &mut self,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let r = self.window.update(&mut self.cx, f).expect("the window");
        self.cx.run_until_parked();
        r
    }

    fn frame(&mut self) {
        super::frame(&mut self.cx, self.window);
    }

    /// `n` seconds in which the window is drawn.
    fn pass(&mut self, n: u64) {
        for _ in 0..n {
            self.frame();
            self.cx.advance_clock(Duration::from_secs(1));
            self.cx.run_until_parked();
        }
    }

    fn keys(&mut self, keys: &'static str) {
        self.frame();
        for k in keys.split(' ') {
            let k = Keystroke::parse(k).expect("a key");
            self.cx
                .update_window(self.window.into(), |_, w, cx| w.dispatch_keystroke(k, cx))
                .expect("the window");
            self.cx.run_until_parked();
        }
    }

    fn type_text(&mut self, text: &str) {
        self.frame();
        for c in text.chars() {
            let (key, key_char) = match c {
                '\n' => ("enter".into(), None),
                ' ' => ("space".into(), Some(" ".into())),
                c => (c.to_lowercase().to_string(), Some(c.to_string())),
            };
            let k = Keystroke {
                modifiers: Default::default(),
                key,
                key_char,
            };
            self.cx
                .update_window(self.window.into(), |_, w, cx| w.dispatch_keystroke(k, cx))
                .expect("the window");
            self.cx.run_until_parked();
            if c == '\n' {
                self.frame(); // the new line's field
            }
        }
    }

    /// The wheel turned over the middle of the page.
    fn wheel(&mut self, down: f32) {
        self.frame();
        let turned = gpui::PlatformInput::Scroll(gpui::ScrollEvent {
            position: gpui::point(px(800.0), px(400.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-down))),
            ..Default::default()
        });
        self.cx
            .update_window(self.window.into(), |_, w, cx| {
                w.dispatch_event(turned, cx);
            })
            .expect("the window");
        self.cx.run_until_parked();
    }

    fn shot(&mut self, name: &str) {
        // As a user sees it: the program with his own sessions, not the demonstration.
        self.ws(|ws, _, _| ws.demo = false);
        super::shoot(&mut self.cx, self.window, name);
    }
}

// ---- What the scenes are made of ----

/// `rows` as the saved sessions, nothing else.
fn fill_store(ws: &mut Workspace, rows: &[(&str, &str, &str, &str, &str, &str)]) {
    let store = ws.store.as_mut().expect("the store");
    let old: Vec<String> = store.entries().iter().map(|e| e.id.clone()).collect();
    for id in old {
        store.remove(&id).expect("remove");
    }
    for path in store.folders().into_iter().rev() {
        let _ = store.apply(Op::DeleteFolder(path));
    }
    for (name, folder, host, user, env, icon) in rows {
        let mut e = Entry {
            name: (*name).into(),
            folder: vec![(*folder).into()],
            host: (*host).into(),
            user: Some((*user).into()),
            environment: (!env.is_empty()).then(|| (*env).into()),
            ..Entry::default()
        };
        e.ssh.engine = myxterm_sessions::Engine::Builtin;
        e.look.icon = (!icon.is_empty()).then(|| (*icon).into());
        store.add(e).expect("add");
    }
    for (folder, icon) in [("Network", "globe"), ("Servers", "rack"), ("Lab", "home")] {
        let set = Op::SetFolderIcon {
            path: vec![folder.into()],
            icon: Some(icon.into()),
        };
        // The first start has no folders.
        let _ = store.apply(set);
    }
    ws.tree.collapsed.clear();
}

fn entry(ws: &Workspace, name: &str) -> Entry {
    let all = ws.store.as_ref().expect("the store").entries();
    all.iter().find(|e| e.name == name).cloned().expect(name)
}

/// Text as a host sends it: line ends, and colours for `<g>` and the like.
fn sent(text: &str) -> Vec<u8> {
    let mut t = text.trim_start_matches('\n').replace('\n', "\r\n");
    for (mark, code) in [
        ("<b>", "1"),
        ("<d>", "2"),
        ("<i>", "7"),
        ("<r>", "31"),
        ("<g>", "32"),
        ("<y>", "33"),
        ("<l>", "1;34"),
        ("<m>", "35"),
        ("<c>", "36"),
        ("</>", "0"),
    ] {
        t = t.replace(mark, &format!("\x1b[{code}m"));
    }
    t.into_bytes()
}

/// A tab with a signed-in pane for each (session, what its host has written), in front.
fn tab(
    ws: &mut Workspace,
    panes: &[(&str, &str)],
    layout: Layout,
    w: &mut Window,
    cx: &mut Context<Workspace>,
) -> u64 {
    let panes: Vec<Pane> = (panes.iter())
        .map(|(name, out)| {
            let e = entry(ws, name);
            // A stream that never opens: nothing is dialled.
            let spec = myxterm_terminal::StreamSpec {
                connecting: None,
                connect: Box::new(|| {
                    loop {
                        std::thread::park();
                    }
                }),
            };
            let target = target_from_entry(&e).expect("a target");
            let v = TerminalView::open_stream_seeded(spec, Identity::Ssh(target), &sent(out), cx)
                .expect("a view");
            v.update(cx, |v, _| v.signed_in_for_picture());
            let mut pane = ws.wire_pane(v, Some(e.id), w, cx);
            pane.dock = Some(false);
            pane
        })
        .collect();
    let tab = TermTab::new(next_tab_uid(cx), panes, 0, layout);
    let key = tab.uid;
    let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
    ws.activate(i, w, cx);
    key
}

fn front(ws: &mut Workspace) -> &mut Pane {
    let i = ws.active_of(MAIN_STRIP);
    match ws.tabs.get_mut(i) {
        Some(Tab::Terminal(t)) => &mut t.panes[t.focused],
        _ => panic!("a terminal tab"),
    }
}

/// Seconds since 1970, the same for the whole run.
fn now() -> u32 {
    static NOW: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *NOW.get_or_init(|| {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        t.map_or(0, |d| d.as_secs() as u32)
    })
}

fn file(name: &str, size: u64, hours: u32) -> FileEntry {
    FileEntry {
        name: name.into(),
        is_dir: false,
        is_symlink: false,
        size,
        mtime: Some(now() - hours * 3600),
        permissions: Some(0o100644),
    }
}

fn dir(name: &str, hours: u32) -> FileEntry {
    FileEntry {
        is_dir: true,
        permissions: Some(0o040755),
        ..file(name, 4096, hours)
    }
}

/// The user's own computer in the Commander.
struct MyFiles(fn() -> Vec<FileEntry>);

impl myxterm_files::drives::DriveSource for MyFiles {
    fn letters(&self) -> u32 {
        0
    }
    fn kind(&self, _: char) -> myxterm_files::drives::Kind {
        myxterm_files::drives::Kind::Disk
    }
    fn label(&self, _: char) -> Option<String> {
        None
    }
    fn list_folder(
        &self,
        path: &Path,
    ) -> Result<myxterm_files::local::LocalListing, myxterm_files::local::LocalError> {
        Ok(myxterm_files::local::LocalListing {
            path: path.into(),
            entries: (self.0)(),
            truncated: false,
            unnamed: 0,
        })
    }
}

fn show_my_files(
    v: &Entity<CommanderView>,
    folder: &str,
    files: fn() -> Vec<FileEntry>,
    cx: &mut App,
) {
    let drives =
        myxterm_files::drives::Drives::new(Arc::new(MyFiles(files)), Duration::from_secs(2));
    v.update(cx, |v, cx| {
        v.set_drives_for_test(drives);
        v.go_local_for_test(Path::new(folder), cx);
    });
}

/// The same once the folder is there: this Mac has no drive letters.
fn no_drives(s: &mut Stage, v: &Entity<CommanderView>) {
    s.ws(|_, _, cx| v.update(cx, |v, _| v.no_drives_for_picture()));
}

fn listing(path: &str, entries: Vec<FileEntry>) -> Event {
    Event::Listing {
        generation: 0,
        path: path.into(),
        entries,
        not_shown: Default::default(),
    }
}

/// The SFTP connection of the pane in front, as after its sign-in.
fn connect_files(ws: &mut Workspace, cx: &mut Context<Workspace>) -> Entity<FileConn> {
    let label = match front(ws).view.read(cx).identity() {
        Identity::Ssh(t) => t.label(),
        _ => panic!("an SSH tab"),
    };
    let root = std::env::temp_dir().join("myxterm-picture-copies");
    let fc = cx.new(|_| FileConn::for_test(&label, None, Conn::Ready, root));
    front(ws).conn = Some(fc.clone());
    fc
}

/// A Commander over the connection of the pane in front.
fn commander(
    ws: &mut Workspace,
    w: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<CommanderView> {
    let fc = connect_files(ws, cx);
    let view = front(ws).view.clone();
    ws.open_commander_for(&view, w, cx);
    let v = ws.tabs.iter().find_map(|t| match t {
        Tab::Commander(v) if v.read(cx).connection() == &fc => Some(v.clone()),
        _ => None,
    });
    v.expect("the Commander")
}

// ---- Background pictures, made here ----

fn wave(x: f32, seed: f32) -> f32 {
    (1..=6).fold(0.0, |sum, i| {
        let f = i as f32;
        sum + (x * f * 2.3 + seed * f * 1.7).sin() / (f * 1.25)
    })
}

fn mixed(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    let k = k.clamp(0.0, 1.0);
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * k)
}

/// Mountains behind each other under a sky from `top` to `low`, with a moon or sun at `disc`.
fn mountains(
    name: &str,
    top: [f32; 3],
    low: [f32; 3],
    near: [f32; 3],
    disc: (f32, f32),
    stars: bool,
) -> PathBuf {
    let (w, h) = (1600u32, 1000u32);
    let picture = image::RgbaImage::from_fn(w, h, |px, py| {
        let (x, y) = (px as f32 / w as f32, py as f32 / h as f32);
        let mut c = mixed(top, low, (y / 0.72).powf(1.4));
        let (dx, dy) = ((x - disc.0) * 1.6, y - disc.1);
        let far = (dx * dx + dy * dy).sqrt();
        c = mixed(c, [255.0, 250.0, 235.0], 0.55 * (-far * 7.0).exp());
        if far < 0.055 {
            c = mixed([255.0, 251.0, 238.0], c, (far - 0.052) / 0.003);
        }
        if stars && y < 0.5 {
            let n = (px / 3).wrapping_mul(374_761_393) ^ (py / 3).wrapping_mul(668_265_263);
            let n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
            if n % 1100 == 0 {
                c = mixed(c, [255.0; 3], 0.75);
            }
        }
        for layer in 0..5 {
            let l = layer as f32;
            let ridge =
                0.50 + l * 0.095 + wave(x * (1.6 + l * 0.7), 1.3 + l * 2.1) * (0.065 - l * 0.006);
            if y > ridge {
                let own = mixed(low, near, 0.25 + l * 0.19);
                // Mist in the valleys.
                c = mixed(own, low, ((y - ridge) * 1.5).min(0.30));
            }
        }
        let [r, g, b] = c.map(|v| v.clamp(0.0, 255.0) as u8);
        image::Rgba([r, g, b, 255])
    });
    let to = std::env::temp_dir().join(name);
    picture.save(&to).expect("the picture");
    to
}

/// Bands of light over a dark sky.
fn lights(name: &str) -> PathBuf {
    let (w, h) = (1200u32, 1200u32);
    let picture = image::RgbaImage::from_fn(w, h, |px, py| {
        let (x, y) = (px as f32 / w as f32, py as f32 / h as f32);
        let mut c = mixed([10.0, 14.0, 44.0], [22.0, 40.0, 70.0], y);
        for (i, own) in [
            [60.0, 235.0, 175.0],
            [80.0, 160.0, 250.0],
            [190.0, 110.0, 245.0],
        ]
        .iter()
        .enumerate()
        {
            let i = i as f32;
            let at = 0.30 + i * 0.17 + wave(x * 1.3 + i, 0.7 + i) * 0.09;
            let d = y - at;
            let k = if d > 0.0 {
                (-d * 26.0).exp()
            } else {
                (d * 5.0).exp()
            };
            c = mixed(c, *own, k * (0.75 + 0.2 * (x * 37.0 + i * 5.0).sin()));
        }
        let [r, g, b] = c.map(|v| v.clamp(0.0, 255.0) as u8);
        image::Rgba([r, g, b, 255])
    });
    let to = std::env::temp_dir().join(name);
    picture.save(&to).expect("the picture");
    to
}

fn night() -> PathBuf {
    let (top, low) = ([120.0, 170.0, 255.0], [255.0, 236.0, 226.0]);
    mountains(
        "mountains.png",
        top,
        low,
        [0.0, 10.0, 70.0],
        (0.74, 0.22),
        true,
    )
}

fn morning() -> PathBuf {
    let (top, low) = ([96.0, 156.0, 214.0], [255.0, 226.0, 196.0]);
    mountains(
        "morning.png",
        top,
        low,
        [44.0, 84.0, 108.0],
        (0.72, 0.24),
        false,
    )
}

fn choice(file: PathBuf, strength: Strength) -> Choice {
    Choice {
        file: file.display().to_string(),
        fit: Fit::Cover,
        strength,
    }
}

fn dark() -> bool {
    theme::theme() != theme::Theme::Light
}

// ---- What the hosts write ----

const WEB_02: &str = "
<g>netops@web-02</>:<l>~</>$ systemctl status nginx --no-pager
<g>\u{25cf}</> nginx.service - A high performance web server and a reverse proxy server
     Loaded: loaded (/usr/lib/systemd/system/nginx.service; <g>enabled</>; preset: <g>enabled</>)
     Active: <g>active (running)</> since Mon 2026-12-14 06:12:09 UTC; 1 week 5 days ago
   Main PID: 1184 (nginx)
      Tasks: 5 (limit: 9254)
     Memory: 21.4M (peak: 34.9M)
        CPU: 14min 52.310s
     CGroup: /system.slice/nginx.service
             \u{251c}\u{2500}1184 \"nginx: master process /usr/sbin/nginx\"
             \u{251c}\u{2500}1185 \"nginx: worker process\"
             \u{2514}\u{2500}1186 \"nginx: worker process\"

<g>netops@web-02</>:<l>~</>$ df -h / /srv
Filesystem      Size  Used Avail Use% Mounted on
/dev/vda1        59G   23G   34G  41% /
/dev/vdb1       197G  121G   67G  65% /srv
<g>netops@web-02</>:<l>~</>$ ls /srv/www
<l>assets</>  <l>blog</>  <l>docs</>  index.html  robots.txt  sitemap.xml
<g>netops@web-02</>:<l>~</>$ uptime
 09:41:27 up 42 days, 19:46,  2 users,  load average: 1.08, 0.92, 0.87
<g>netops@web-02</>:<l>~</>$ ";

const TOP: &str = "
top - 09:41:27 up 42 days, 19:46,  2 users,  load average: 1.08, 0.92, 0.87
Tasks: <b>164</> total,   <b>2</> running, <b>162</> sleeping,   <b>0</> stopped,   <b>0</> zombie
%Cpu(s): <b>29.4</> us,  <b>9.1</> sy,  0.0 ni, <b>61.0</> id,  0.3 wa,  0.0 hi,  0.2 si,  0.0 st
MiB Mem :   <b>7939.5</> total,    612.4 free,   3193.6 used,   4133.5 buff/cache
MiB Swap:   <b>2048.0</> total,   1848.6 free,    199.4 used.   4745.9 avail Mem

<i>    PID USER      PR  NI    VIRT    RES  %CPU  %MEM     TIME+ COMMAND            </>
   2210 www-data  20   0 1012.4m 214.8m  88.2   2.7 612:44.10 node
   1185 www-data  20   0   68.1m  18.9m  21.6   0.2 201:09.55 nginx
   1186 www-data  20   0   68.0m  18.7m  17.9   0.2 198:51.02 nginx
   1420 postgres  20   0  371.6m 148.2m   9.3   1.9 144:20.73 postgres
   1533 redis     20   0   72.9m  21.5m   3.7   0.3  98:12.36 redis-server
    912 root      20   0 1284.7m  42.0m   1.3   0.5  40:02.18 containerd
  48193 netops    20   0   11.9m   5.6m   0.7   0.1   0:00.21 top
    633 root      20   0  289.4m  27.1m   0.3   0.3  12:31.90 rsyslogd
      1 root      20   0  167.2m  12.4m   0.0   0.2   3:18.44 systemd
      2 root      20   0    0.0m   0.0m   0.0   0.0   0:01.02 kthreadd
     15 root      20   0    0.0m   0.0m   0.0   0.0   2:44.87 ksoftirqd/0
    402 root      19  -1   66.3m  21.8m   0.0   0.3   1:52.61 systemd-journal
    455 root      20   0   28.9m   7.7m   0.0   0.1   0:09.83 systemd-udevd
    871 root      20   0   12.1m   8.8m   0.0   0.1   0:02.27 sshd
   1184 root      20   0   66.8m   9.9m   0.0   0.1   0:00.39 nginx
";

const SWITCH: &str = "
sw-core-01#show interfaces status

Port      Name               Status       Vlan       Duplex  Speed Type
Gi1/0/1   uplink fw-edge-01  <g>connected</>    trunk      a-full a-1000 10/100/1000BaseTX
Gi1/0/2   uplink sw-core-02  <g>connected</>    trunk      a-full a-1000 10/100/1000BaseTX
Gi1/0/3   web-01             <g>connected</>    20         a-full a-1000 10/100/1000BaseTX
Gi1/0/4   web-02             <g>connected</>    20         a-full a-1000 10/100/1000BaseTX
Gi1/0/5   db-01              <g>connected</>    30         a-full a-1000 10/100/1000BaseTX
Gi1/0/6   printer floor 2    <y>notconnect</>   40           auto   auto 10/100/1000BaseTX
Gi1/0/7                      disabled     1            auto   auto 10/100/1000BaseTX
Gi1/0/8   ap-floor-2         <g>connected</>    50         a-full a-1000 10/100/1000BaseTX

sw-core-01#show logging | include UPDOWN
Dec 26 09:12:41.118: %LINK-3-UPDOWN: Interface GigabitEthernet1/0/6, changed state to down
Dec 26 09:12:42.119: %LINEPROTO-5-UPDOWN: Line protocol on Interface Vlan40, changed state to down
sw-core-01#";

const ROUTER_LOG: &str = "
rtr-wan-01#terminal monitor
rtr-wan-01#
Dec 26 09:14:02: %BGP-5-ADJCHANGE: neighbor 198.51.100.1 Down Hold timer expired
Dec 26 09:14:02: %BGP-3-NOTIFICATION: sent to neighbor 198.51.100.1 4/0 (hold time expired)
Dec 26 09:14:09: %TRACK-6-STATE: 10 ip sla 10 reachability Up -> Down
Dec 26 09:14:31: %LINK-3-UPDOWN: Interface GigabitEthernet0/0/1, changed state to down
Dec 26 09:14:33: %LINK-3-UPDOWN: Interface GigabitEthernet0/0/1, changed state to up
Dec 26 09:14:35: customer-7 circuit flapping, 3 changes in 60 s
Dec 26 09:14:52: %BGP-5-ADJCHANGE: neighbor 198.51.100.1 Up
Dec 26 09:14:58: %TRACK-6-STATE: 10 ip sla 10 reachability Down -> Up
Dec 26 09:15:10: customer-7 circuit stable

rtr-wan-01#show ip bgp summary
BGP router identifier 192.0.2.254, local AS number 64500
BGP table version is 48211, main routing table version 48211

Neighbor        V    AS MsgRcvd MsgSent   TblVer  InQ OutQ Up/Down  State/PfxRcd
198.51.100.1    4 64501  918233  402118    48211    0    0 00:00:18      9211
198.51.100.5    4 64502  771002  402094    48211    0    0 6w1d          9208
203.0.113.9     4 64510   60218   60214    48211    0    0 6w1d            14
rtr-wan-01#";

// ---- The scenes ----

fn background(s: &mut Stage) {
    let file = if dark() { night() } else { morning() };
    s.ws(|ws, w, cx| {
        ws.set_term_picture(choice(file, Strength::Strong), cx);
        tab(ws, &[("web-02", WEB_02)], Layout::Columns, w, cx);
    });
    watch(s, "web-02");
}

/// [`background`] with the picture of `MYXTERM_PICTURE_BACKGROUND`. The sidebar is closed: more of it is seen.
fn background_own(s: &mut Stage) {
    let Some(file) = std::env::var_os("MYXTERM_PICTURE_BACKGROUND") else {
        return;
    };
    s.ws(|ws, w, cx| {
        ws.set_term_picture(choice(file.into(), Strength::Strong), cx);
        tab(ws, &[("web-02", WEB_02)], Layout::Columns, w, cx);
        ws.sidebar_open = false;
        cx.notify();
    });
    watch(s, "web-02");
}

/// A picture of its own for each of the two sessions.
fn background_split(s: &mut Stage) {
    let pictures = [("web-02", night()), ("cache-01", lights("lights.png"))];
    s.ws(|ws, w, cx| {
        for (name, file) in pictures {
            let mut e = entry(ws, name);
            e.terminal.picture = Some(choice(file, Strength::Strong));
            ws.store
                .as_mut()
                .expect("the store")
                .update(e)
                .expect("update");
        }
        let left = "
<g>netops@web-02</>:<l>~</>$ tail -n 8 access.log
198.51.100.7 GET / <g>200</> 5124
198.51.100.7 GET /assets/site.css <g>200</> 18201
203.0.113.40 GET /docs/ <g>200</> 7710
203.0.113.40 GET /docs/install <g>200</> 9032
198.51.100.23 GET /old-page <y>404</> 162
198.51.100.23 GET / <g>200</> 5124
203.0.113.88 POST /api/login <g>200</> 311
203.0.113.88 GET /api/me <g>200</> 540
<g>netops@web-02</>:<l>~</>$ curl -sI localhost | head -3
HTTP/1.1 200 OK
Server: nginx
Content-Type: text/html
<g>netops@web-02</>:<l>~</>$ ";
        let right = "
<g>netops@cache-01</>:<l>~</>$ redis-cli info stats
# Stats
total_connections_received:182044
total_commands_processed:96120733
instantaneous_ops_per_sec:1284
keyspace_hits:81204417
keyspace_misses:2210938
evicted_keys:0
<g>netops@cache-01</>:<l>~</>$ redis-cli dbsize
(integer) 418206
<g>netops@cache-01</>:<l>~</>$ free -h | head -2
        total   used   free  available
Mem:    3.8Gi  1.9Gi  612Mi      1.7Gi
<g>netops@cache-01</>:<l>~</>$ ";
        tab(
            ws,
            &[("web-02", left), ("cache-01", right)],
            Layout::Columns,
            w,
            cx,
        );
    });
    watch(s, "web-02");
}

fn background_settings(s: &mut Stage) {
    let file = if dark() { night() } else { morning() };
    s.ws(|ws, w, cx| {
        ws.set_term_picture(choice(file, Strength::Medium), cx);
        ws.open_settings_words("background image", w, cx)
    });
    s.wheel(84.0);
}

fn monitor(s: &mut Stage) {
    s.ws(|ws, w, cx| {
        tab(ws, &[("web-02", TOP)], Layout::Columns, w, cx);
        (ws.sidebar_width, ws.history.height) = (Some(320.0), Some(390.0));
        ws.toggle_side_panel(Side::Monitor, cx);
    });
    watch(s, "web-02");
    s.pass(330);
}

/// Start was pressed for the host of the last tab: its figures are in the status bar.
fn watch(s: &mut Stage, name: &str) {
    let host = crate::monitor::tests::Host::on(s.cx.background_executor().clone());
    *host.says.lock().expect("says") = Some(Box::new(busy_host()));
    s.ws(|ws, _, cx| {
        let key = ws.tabs.iter().last().expect("a tab").key();
        sidebar_monitor::tests::fake(ws, key, host);
        let e = entry(ws, name);
        ws.monitor_hosts.push(format!("{} {}:22", e.id, e.host));
        cx.notify();
    });
    s.pass(8);
}

/// A web server with four CPUs under some load, as its /proc and `df` tell it.
fn busy_host() -> impl FnMut(&str) -> Option<String> + Send {
    const TICKS: u64 = 800; // two seconds of four CPUs
    let load = [
        18, 21, 26, 24, 31, 44, 39, 28, 23, 20, 25, 37, 52, 46, 33, 27, 22, 19, 24, 25,
    ];
    let (mut n, mut user, mut sys, mut idle) = (0usize, 8_120_000u64, 2_140_000u64, 93_000_000u64);
    let (mut received, mut sent) = (91_200_000_000u64, 402_800_000_000u64);
    move |q| {
        Some(match q {
            "s" => {
                n += 1;
                let busy = TICKS * load[n % load.len()] / 100;
                user += busy * 7 / 10;
                sys += busy * 3 / 10;
                idle += TICKS - busy;
                received += 26_000 * load[(n + 3) % load.len()];
                sent += 148_000 * load[(n + 1) % load.len()];
                format!(
                    "cpu  {user} 0 {sys} {idle} 0 0 0 0 0 0\n1.08 0.92 0.87 2/412 48193\n{}.00 1.00\n\
                     MYXMON1 mem\nMemTotal: 8130048 kB\nMemFree: 627098 kB\nMemAvailable: 4859800 kB\n\
                     SwapTotal: 2097148 kB\nSwapFree: 1892966 kB\nMYXMON1 net\n\
                     eth0: {received} 1 0 0 0 0 0 0 {sent} 1 0 0 0 0 0 0\nMYXMON1 route\n\
                     eth0\t00000000\t010200C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n",
                    3_699_960 + 2 * n
                )
            }
            "c" => "4\n\n\n".into(),
            "m" => "/ ext4\n/srv ext4\n".into(),
            "d" | "l" => "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                 /dev/vda1 61796348 24117248 35651584 41% /\n\
                 /dev/vdb1 206292968 126877696 70254592 65% /srv\n"
                .into(),
            "p" => {
                let mut t = format!("cpu  {user} 0 {sys} {idle} 0 0 0 0 0 0\n");
                // Name, share of one CPU in thousandths, memory in pages.
                for (pid, name, share, pages) in [
                    (2210, "node", 382, 54_990),
                    (1185, "nginx", 216, 4_840),
                    (1186, "nginx", 179, 4_790),
                    (1420, "postgres", 93, 37_940),
                    (1533, "redis-server", 37, 5_500),
                    (912, "containerd", 13, 10_750),
                    (48193, "top", 7, 1_430),
                ] {
                    let ticks = (user + sys + idle) / 4 * share / 1000;
                    t += &format!(
                        "{pid} ({name}) S 1 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 100 1000 {pages} 0\n"
                    );
                }
                t
            }
            _ => return None,
        })
    }
}

fn snippets(s: &mut Stage) {
    s.ws(|ws, w, cx| {
        tab(ws, &[("sw-core-01", SWITCH)], Layout::Columns, w, cx);
        let all = ws.snippets().expect("the snippets");
        for (name, text) in [
            ("Interfaces", "show interfaces status"),
            ("Port errors", "show int ${port} counters"),
            ("Port log", "show logging | inc ${port}"),
            ("Save config", "write memory"),
            ("Find address", "show ip arp ${address}"),
            ("MAC table", "show mac address-table"),
            ("Disk use", "df -h"),
            ("Failed units", "systemctl --failed --no-pager"),
        ] {
            all.add(name, text).expect("a snippet");
        }
        (ws.sidebar_width, ws.history.height) = (Some(320.0), Some(290.0));
        ws.toggle_side_panel(Side::Snippets, cx);
    });
}

fn releases() -> Vec<FileEntry> {
    vec![
        dir("archive", 24 * 40),
        file("CHANGES.txt", 18_204, 26),
        file("firmware-2.8.1.bin", 48_234_496, 24 * 9),
        file("firmware-2.9.0.bin", 49_807_360, 26),
        file("firmware-2.9.0.bin.sha256", 65, 26),
        file("release-notes.pdf", 412_880, 27),
    ]
}

fn ftp(s: &mut Stage) {
    let v = s.ws(|ws, w, cx| {
        let e = Entry {
            name: "files".into(),
            kind: Kind::Ftp,
            host: "files.example.com".into(),
            user: Some("netops".into()),
            folder: vec!["Servers".into()],
            ..Entry::default()
        };
        let store = ws.store.as_mut().expect("the store");
        let id = store.add(e).expect("add");
        let e = ws.entry_by_id(&id).cloned().expect("the session");
        let v = ws.files_tab_at_end(&e, cx).expect("a tab");
        ws.activate(ws.tabs.len() - 1, w, cx);
        show_my_files(&v, "/Users/netops/Releases", releases, cx);
        v
    });
    no_drives(s, &v);
    let caps = myxterm_files::Caps {
        exclusive_create: false,
        verify_by_handle: false,
        noclobber_commit: myxterm_files::NoclobberCommit::CheckedRename,
        atomic_replace: true,
        hash: myxterm_files::HashCap::Sha256,
        exact_mtime: true,
        set_mtime: true,
        set_mode: false,
        lstat: true,
        concurrent_ops: false,
        utf8_names: true,
        in_place_new: true,
        staged_upload: true,
        implicit_folders: false,
        read_from: true,
    };
    let told = [
        Event::FtpSignedIn(Box::new(myxterm_files::FtpSignedIn {
            caps,
            user: "netops".into(),
            unencrypted_credential: false,
            remembered: None,
        })),
        Event::Ready {
            home: "/pub".into(),
        },
        listing(
            "/pub/firmware",
            vec![
                dir("2024", 24 * 400),
                dir("2025", 24 * 120),
                file("CHANGES.txt", 17_731, 24 * 9),
                file("firmware-2.8.0.bin", 48_103_424, 24 * 31),
                file("firmware-2.8.1.bin", 48_234_496, 24 * 9),
                file("index.html", 2_204, 24 * 9),
                file("README.txt", 1_120, 24 * 200),
            ],
        ),
    ];
    for e in told {
        s.ws(|_, _, cx| {
            let fc = v.read(cx).connection().clone();
            fc.update(cx, |f, cx| f.event_for_test(e, cx))
        });
    }
}

fn my_site() -> Vec<FileEntry> {
    vec![
        dir("assets", 30),
        dir("docs", 30),
        file("404.html", 1_804, 24 * 20),
        file("changelog.html", 22_190, 3),
        file("download.html", 14_377, 3),
        file("favicon.ico", 4_286, 24 * 90),
        file("features.html", 31_552, 24 * 6),
        file("index.html", 18_044, 3),
        file("robots.txt", 68, 24 * 90),
        file("sitemap.xml", 9_120, 3),
        file("style.css", 27_913, 24 * 6),
    ]
}

fn their_site() -> Vec<FileEntry> {
    vec![
        dir("assets", 24 * 6),
        dir("docs", 24 * 6),
        file("404.html", 1_804, 24 * 20),
        file("changelog.html", 21_006, 24 * 6),
        file("favicon.ico", 4_286, 24 * 90),
        file("features.html", 31_552, 24 * 6),
        file("index.html", 17_921, 24 * 6),
        file("maintenance.html", 902, 24 * 45),
        file("robots.txt", 68, 24 * 90),
        file("sitemap.xml", 8_871, 24 * 6),
        file("style.css", 27_913, 24 * 6),
    ]
}

/// The user's folder beside the one on web-02.
fn site_commander(s: &mut Stage) -> (Entity<CommanderView>, Entity<FileConn>) {
    let (v, fc) = s.ws(|ws, w, cx| {
        tab(ws, &[("web-02", WEB_02)], Layout::Columns, w, cx);
        let v = commander(ws, w, cx);
        show_my_files(&v, "/Users/netops/site", my_site, cx);
        let fc = v.read(cx).connection().clone();
        (v, fc)
    });
    s.ws(|_, _, cx| {
        fc.update(cx, |f, cx| {
            f.event_for_test(listing("/srv/www", their_site()), cx)
        })
    });
    (v, fc)
}

fn compare(s: &mut Stage) {
    let (v, _) = site_commander(s);
    no_drives(s, &v);
    s.ws(|_, w, cx| {
        let focus = v.read(cx).local_focus_for_test();
        w.focus(&focus, cx)
    });
    s.keys("shift-f2");
}

/// One file up and checked, one on its way, more waiting.
fn queue(s: &mut Stage) -> Entity<FileConn> {
    let (v, fc) = site_commander(s);
    let sha = "9f2c41d07be35a86c10d9b7e4f6a2853bd17c0e94a5f3b2861dce07f95ab3e14";
    s.ws(|_, _, cx| {
        fc.update(cx, |f, cx| {
            let to = || "/srv/www".to_string();
            let copy = myxterm_files::Mode::Copy;
            f.transfers
                .started(vec![(1, "index.html".into(), 18_044)], true, copy, to());
            f.event_for_test(
                Event::TransferDone {
                    id: 1,
                    name: "index.html".into(),
                    local_or_remote: "/srv/www/index.html".into(),
                    bytes: 18_044,
                    verified: Verified::Sha256(sha.into()),
                    commit: myxterm_files::Commit::Link,
                    source: Default::default(),
                    continued: None,
                    changed: false,
                },
                cx,
            );
            f.transfers.started(
                vec![
                    (2, "media-2026.tar.gz".into(), 734_003_200),
                    (3, "changelog.html".into(), 22_190),
                    (4, "download.html".into(), 14_377),
                ],
                true,
                copy,
                to(),
            );
            f.event_for_test(
                Event::TransferProgress {
                    id: 2,
                    name: "media-2026.tar.gz".into(),
                    done: 456_340_275,
                    total: 734_003_200,
                },
                cx,
            );
        })
    });
    s.frame(); // the panels are read again after a transfer
    no_drives(s, &v);
    fc
}

fn transfers(s: &mut Stage) {
    queue(s);
}

/// "Pause" holds the whole queue of a connection.
fn transfers_paused(s: &mut Stage) {
    let fc = queue(s);
    s.ws(|_, _, cx| fc.update(cx, |f, cx| f.toggle_paused(cx)));
}

fn preview(s: &mut Stage) {
    let text = r#"{
  "service": "status-page",
  "listen": "127.0.0.1:8080",
  "public_url": "https://status.example.com",
  "log": {
    "level": "info",
    "file": "/var/log/status-page/app.log",
    "keep_days": 14
  },
  "database": {
    "host": "db-01.example.com",
    "port": 5432,
    "name": "status",
    "pool": 8,
    "tls": true
  },
  "checks": [
    { "name": "web-01", "url": "https://web-01.example.com/healthz", "every_s": 30 },
    { "name": "web-02", "url": "https://web-02.example.com/healthz", "every_s": 30 },
    { "name": "core switch", "ping": "192.0.2.11", "every_s": 10 }
  ],
  "notify": {
    "email": ["noc@example.com"],
    "after_failures": 3
  }
}
"#;
    let path = "/srv/app/config.json";
    let fc = s.ws(|ws, w, cx| {
        tab(ws, &[("web-02", WEB_02)], Layout::Columns, w, cx);
        let fc = connect_files(ws, cx);
        let view = front(ws).view.clone();
        ws.open_preview(&view, path, w, cx);
        fc
    });
    s.frame();
    s.ws(|_, _, cx| {
        fc.update(cx, |f, cx| {
            let generation = f.test_previews.borrow().last().expect("asked").1;
            let answer = myxterm_files::Preview {
                path: path.into(),
                size: Some(text.len() as u64),
                mtime: Some(now() - 26 * 3600),
                data: text.into(),
                complete: true,
            };
            let result = Ok(answer);
            f.event_for_test(Event::Preview { generation, result }, cx)
        })
    });
}

fn import(s: &mut Stage) {
    s.ws(|ws, w, cx| ws.import_sessions(ImportSource::Other, w, cx));
}

/// The Import button of the Hosts page.
fn import_menu(s: &mut Stage) {
    s.ws(|ws, _, cx| ws.open_menu(MenuTarget::Import, gpui::point(px(900.0), px(120.0)), cx));
}

/// The first start: no session yet.
fn import_start(s: &mut Stage) {
    s.ws(|ws, _, _| fill_store(ws, &[]));
}

/// A host that answers one command.
struct Answers {
    command: &'static str,
    said: String,
}

impl Channels for Answers {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async { Err(OpenError::Failed("no".into())) })
    }
    fn exec(
        &self,
        _: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async { Err("no".into()) })
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        assert_eq!(command, self.command, "nothing else is asked");
        Box::pin(async move {
            use tokio::io::AsyncWriteExt as _;
            let (ours, mut theirs) = tokio::io::duplex(1 << 16);
            (theirs.write_all(self.said.as_bytes()).await).map_err(|e| e.to_string())?;
            Ok(Box::new(ours) as Box<dyn SftpIo>)
        })
    }
    fn server_software(&self) -> Option<String> {
        Some("SSH-2.0-OpenSSH_9.6".into())
    }
}

const DOCKER: &str = "
<g>netops@docker-01</>:<l>~</>$ docker compose up -d
[+] Running 4/4
 <g>\u{2714}</> Container shop-db-1      <g>Healthy</>
 <g>\u{2714}</> Container shop-cache-1   <g>Started</>
 <g>\u{2714}</> Container shop-api-1     <g>Started</>
 <g>\u{2714}</> Container shop-web-1     <g>Started</>
<g>netops@docker-01</>:<l>~</>$ curl -s localhost:8080/healthz
{\"status\":\"ok\"}
<g>netops@docker-01</>:<l>~</>$ ";

fn containers(s: &mut Stage) {
    let rows: String = [
        (
            "shop-web-1",
            "nginx:1.29",
            "Up 3 hours",
            "0.0.0.0:8080->80/tcp",
        ),
        (
            "shop-api-1",
            "registry.example.com/shop/api:2.4",
            "Up 3 hours",
            "3000/tcp",
        ),
        ("shop-cache-1", "redis:8", "Up 3 hours", "6379/tcp"),
        (
            "shop-db-1",
            "postgres:18",
            "Up 3 hours (healthy)",
            "5432/tcp",
        ),
        (
            "grafana",
            "grafana/grafana:12.3.0",
            "Up 9 days",
            "0.0.0.0:3001->3000/tcp",
        ),
        (
            "backup",
            "registry.example.com/backup:1.8",
            "Exited (0) 7 hours ago",
            "",
        ),
    ]
    .iter()
    .enumerate()
    .map(|(i, (name, image, status, ports))| {
        let id = format!(
            "{0:032x}{0:032x}",
            (i as u128 + 3).wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835)
        );
        format!("{:.64}|{name}|{image}|{status}|{ports}\n", id)
    })
    .collect();
    let host = Arc::new(Answers {
        command: myxterm_containers::LIST,
        said: format!("MYXCONT1 engine docker\n{rows}MYXCONT1 rc 0\nMYXCONT1 end\n"),
    });
    s.ws(|ws, w, cx| {
        tab(ws, &[("docker-01", DOCKER)], Layout::Columns, w, cx);
        ws.containers_fake = Some(host);
        ws.open_containers(w, cx)
    });
}

fn tmux(s: &mut Stage) {
    let t = now() as u64;
    let said = format!(
        "MYXTMUX1 tmux 3.5a\n$0 3 0 {} deploy\n$2 1 0 {} logs\n$3 5 1 {} monitoring\n$5 2 0 {} upgrade-db\nMYXTMUX1 end\n",
        t - 900_000,
        t - 400_000,
        t - 86_000,
        t - 7_000
    );
    s.ws(|ws, w, cx| {
        tab(ws, &[("web-02", WEB_02)], Layout::Columns, w, cx);
        ws.tmux_for_picture(said.as_bytes(), w, cx)
    });
}

fn split_prod(s: &mut Stage) {
    let switch = "
sw-core-01#show ip interface brief
Interface        IP-Address      Status   Protocol
Vlan1            unassigned      <y>down</>     <y>down</>
Vlan20           192.0.2.11      <g>up</>       <g>up</>
Vlan30           192.0.2.75      <g>up</>       <g>up</>
Gi1/0/1          unassigned      <g>up</>       <g>up</>
Gi1/0/6          unassigned      <y>down</>     <y>down</>
sw-core-01#";
    let web = "
<g>netops@web-02</>:<l>~</>$ tail -n 6 access.log
198.51.100.7 GET / <g>200</> 5124
203.0.113.40 GET /docs/ <g>200</> 7710
198.51.100.23 GET /old-page <y>404</> 162
203.0.113.88 POST /api/login <g>200</> 311
203.0.113.88 GET /api/me <g>200</> 540
198.51.100.7 GET /assets/site.css <g>200</> 18201
<g>netops@web-02</>:<l>~</>$ ";
    let docker = "
<g>netops@docker-01</>:<l>~</>$ docker ps
NAMES          STATUS
shop-web-1     Up 3 hours
shop-api-1     Up 3 hours
shop-cache-1   Up 3 hours
shop-db-1      Up 3 hours (healthy)
<g>netops@docker-01</>:<l>~</>$ ";
    let cache = "
<g>netops@cache-01</>:<l>~</>$ redis-cli info memory
# Memory
used_memory_human:1.62G
used_memory_peak_human:1.90G
maxmemory_human:3.00G
mem_fragmentation_ratio:1.04
<g>netops@cache-01</>:<l>~</>$ ";
    s.ws(|ws, w, cx| {
        let panes = [
            ("sw-core-01", switch),
            ("web-02", web),
            ("docker-01", docker),
            ("cache-01", cache),
        ];
        tab(ws, &panes, Layout::Grid, w, cx);
    });
}

fn own_words(ws: &mut Workspace) {
    ws.highlight_rules = [
        ("BGP", "address", false),
        ("customer-7", "warning", true),
        ("flap(ping|ped)", "error", true),
    ]
    .map(|(text, colour, tell)| crate::app_settings::HighlightRule {
        text: text.into(),
        colour: colour.into(),
        pattern: text.contains('('),
        tell,
    })
    .into();
    own_rules::apply(&ws.highlight_rules);
}

fn highlight(s: &mut Stage) {
    s.ws(|ws, w, cx| {
        own_words(ws);
        tab(ws, &[("rtr-wan-01", ROUTER_LOG)], Layout::Columns, w, cx);
    });
}

fn highlight_rules(s: &mut Stage) {
    highlight(s);
    s.ws(|ws, w, cx| ws.open_own_rules_for_picture(w, cx));
}

fn copy_mode(s: &mut Stage) {
    let out = "
<g>netops@web-02</>:<l>~</>$ ip -br address
lo      UNKNOWN  127.0.0.1/8 ::1/128
eth0    UP       198.51.100.22/24 2001:db8:51::22/64
<g>netops@web-02</>:<l>~</>$ git -C /srv/www log --oneline -4
<y>5743623e</> Fix the opening hours on the contact page
<y>47c408e3</> New photos, see https://example.com/issues/12
<y>b21f90aa</> Shorter titles
<y>0c7d15f2</> Add the sitemap
<g>netops@web-02</>:<l>~</>$ sha256sum /srv/www/index.html
9f2c41d07be35a86c10d9b7e4f6a2853bd17c0e94a5f3b2861dce07f95ab3e14  /srv/www/index.html
<g>netops@web-02</>:<l>~</>$ grep -r proxy_pass /etc/nginx/sites-enabled
/etc/nginx/sites-enabled/shop.conf:    proxy_pass http://192.0.2.80:3000;
<g>netops@web-02</>:<l>~</>$ ";
    s.ws(|ws, w, cx| {
        tab(ws, &[("web-02", out)], Layout::Columns, w, cx);
    });
    watch(s, "web-02");
    s.frame();
    s.ws(|ws, _, cx| {
        let v = front(ws).view.clone();
        v.update(cx, |v, cx| v.copy_mode_for_test(true, cx))
    });
}

fn compose(s: &mut Stage) {
    s.ws(|ws, w, cx| {
        tab(
            ws,
            &[("sw-core-02", &SWITCH.replace("sw-core-01#", "sw-core-02#"))],
            Layout::Columns,
            w,
            cx,
        );
    });
    s.frame();
    s.ws(|ws, w, cx| ws.open_compose(w, cx));
    s.type_text(
        "configure terminal\ninterface GigabitEthernet1/0/6\n description printer floor 2\n \
         switchport access vlan 40\n no shutdown\nend",
    );
}

#[cfg(feature = "agents")]
fn agent_approval(s: &mut Stage) {
    use crate::agents_backend::Fake;
    let (tx, rx) = futures::channel::mpsc::unbounded();
    let fake = std::rc::Rc::new(Fake::new(tx));
    let mut card = crate::agents_desk::tests::card(
        "r1",
        "opencode",
        "docker-01",
        "docker logs --tail 50 shop-api-1",
    );
    card.profile_name = "docker-01".into();
    card.destination = "netops@docker-01.example.com:22".into();
    card.reason = Some("Find out why the shop's API restarted this morning.".into());
    card.expected = Some("The last 50 lines of the container's log".into());
    card.grant_expires = Some(jiff::Timestamp::now() + jiff::SignedDuration::from_mins(110));
    s.ws(|ws, _, cx| {
        ws.demo = false;
        ws.agents_enabled = true;
        ws.agents_attach(fake.clone(), rx, cx)
    });
    fake.send(myxterm_agent_service::Event::Approval(Box::new(card)));
    s.cx.run_until_parked();
    s.ws(|ws, w, cx| {
        let i = (ws.tabs.iter()).position(|t| matches!(t, Tab::Agent(_)));
        ws.activate(i.expect("the agent's tab"), w, cx)
    });
    // The card can't be approved in its first moments on screen; that delay is real time.
    s.frame();
    std::thread::sleep(myxterm_agent_policy::rules::limits::ARMING * 2);
    s.pass(2);
}

fn hosts(s: &mut Stage) {
    s.ws(|ws, _, cx| {
        for f in ["env:prod", "folder:Network", "kind:ssh -env:prod"] {
            ws.set_filter(f.into(), cx);
            ws.toggle_saved_search(cx);
        }
        ws.set_filter(String::new(), cx);
    });
}

/// The tree, a terminal and the files of its host: the usual day.
fn workstation(s: &mut Stage) {
    let fc = s.ws(|ws, w, cx| {
        let quiet = "
sw-core-01#show clock
09:38:12.402 UTC Sat Dec 26 2026
sw-core-01#";
        tab(ws, &[("sw-core-01", quiet)], Layout::Columns, w, cx);
        let out = "
<g>netops@web-stg-01</>:<l>/srv/www</>$ systemctl is-active nginx
active
<g>netops@web-stg-01</>:<l>/srv/www</>$ df -h / /srv
Filesystem   Size  Used Avail Use% Mounted on
/dev/vda1     59G   23G   34G  41% /
/dev/vdb1    197G  121G   67G  65% /srv
<g>netops@web-stg-01</>:<l>/srv/www</>$ sudo nginx -t
nginx: configuration file syntax is <g>ok</>
nginx: configuration file test is <g>successful</>
<g>netops@web-stg-01</>:<l>/srv/www</>$ sudo systemctl reload nginx
<g>netops@web-stg-01</>:<l>/srv/www</>$ curl -sI localhost
HTTP/1.1 <g>200</> OK
Server: nginx
Content-Type: text/html
Content-Length: 17921
<g>netops@web-stg-01</>:<l>/srv/www</>$ tail -n 5 access.log
198.51.100.7 GET / <g>200</> 17921
198.51.100.7 GET /style.css <g>200</> 27913
203.0.113.40 GET /docs/ <g>200</> 7710
198.51.100.23 GET /old-page <y>404</> 1804
203.0.113.88 GET /features.html <g>200</> 31552
<g>netops@web-stg-01</>:<l>/srv/www</>$ ";
        tab(ws, &[("web-stg-01", out)], Layout::Columns, w, cx);
        let fc = connect_files(ws, cx);
        let view = front(ws).view.clone();
        ws.ensure_files_for(&view, cx);
        front(ws).dock = Some(true);
        fc
    });
    s.ws(|_, _, cx| {
        let mut all = their_site();
        all.push(file("access.log", 8_402_911, 0));
        fc.update(cx, |f, cx| f.event_for_test(listing("/srv/www", all), cx))
    });
    watch(s, "web-stg-01");
}
