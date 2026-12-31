//! Pictures of the program for a person to look at, drawn by the real renderer and fonts into files: no screen, no
//! window, no permission to record the screen. Not a check: nothing is compared.
//!
//! ```sh
//! MYXTERM_PICTURES=/some/folder cargo nextest run -p myxterm-desktop --features agents \
//!     --run-ignored only -E 'test(picture_tests::draw)'
//! ```
//! `MYXTERM_PICTURE_LANG=de`, `MYXTERM_PICTURE_THEME=dark` (or `graphite`, `light`, `contrast`),
//! `MYXTERM_PICTURE_SIZE=800x500`, `MYXTERM_PICTURE_ONLY=kube,proxmox`: only those whose names begin so.

use super::*;
use gpui::HeadlessAppContext;
use std::sync::Arc;

#[path = "picture_site_tests.rs"]
mod site;

/// A pane whose host sends `out` once `wait` says so, then nothing more.
fn received(
    out: Vec<u8>,
    wait: std::sync::mpsc::Receiver<()>,
    cx: &mut App,
) -> Entity<TerminalView> {
    struct Quiet;
    impl myxterm_terminal::StreamControl for Quiet {
        fn close(&self) {}
    }
    struct Then(std::io::Cursor<Vec<u8>>);
    impl std::io::Read for Then {
        fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(to)? {
                0 => loop {
                    std::thread::park();
                },
                n => Ok(n),
            }
        }
    }
    let spec = myxterm_terminal::StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            let _ = wait.recv();
            Ok(myxterm_terminal::Stream {
                reader: Box::new(Then(std::io::Cursor::new(out))),
                writer: Box::new(std::io::sink()),
                control: Arc::new(Quiet),
                banner: None,
            })
        }),
    };
    let host = Identity::Telnet {
        host: "192.0.2.17".into(),
        port: 23,
        via: None,
    };
    TerminalView::open_stream(spec, host, cx).expect("a view")
}

pub(super) type Prepare = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// What is drawn, by file name. Each starts from what the one before left, with its tab in front.
const PICTURES: &[(&str, Prepare)] = &[
    ("hosts", |_, _, _| {}),
    ("about", |ws, w, cx| ws.open_about(w, cx)),
    ("help", |ws, w, cx| ws.open_help(HelpAt::Pages, w, cx)),
    ("my-data", |ws, w, cx| ws.open_help(HelpAt::Data, w, cx)),
    ("licences", |ws, w, cx| {
        ws.open_help(HelpAt::Licences, w, cx)
    }),
    ("settings", |ws, w, cx| ws.open_settings(w, cx)),
    ("settings-sync", |ws, w, cx| {
        ws.open_settings_words("sync", w, cx)
    }),
    ("settings-ssh", |ws, w, cx| {
        ws.open_settings_words("clipboard", w, cx)
    }),
    ("updates", |ws, w, cx| ws.open_updates(w, cx)),
    ("workspaces", |ws, w, cx| ws.open_workspaces_page(w, cx)),
    ("credentials", |ws, w, cx| ws.open_credentials(w, cx)),
    ("tunnels", |ws, w, cx| ws.open_tunnels(w, cx)),
    ("nettools", |ws, w, cx| ws.open_nettools(w, cx)),
    ("folder-menu", |ws, w, cx| ws.folder_menu_for_picture(w, cx)),
    ("link-card", |ws, w, cx| ws.link_for_picture(w, cx)),
    ("link-programs", |ws, w, cx| ws.open_link_programs(w, cx)),
    ("ports", |ws, w, cx| {
        ws.open_nettools(w, cx);
        let page = ws.tabs.iter().find_map(|t| match t {
            Tab::NetTools(v) => Some(v.clone()),
            _ => None,
        });
        if let Some(v) = page {
            v.update(cx, |v, cx| v.show_ports_for_test(cx));
        }
    }),
    ("network-scan", |ws, w, cx| {
        ws.open_nettools(w, cx);
        if let Some(v) = ws.nettools_page() {
            let scan = v.update(cx, |v, cx| v.scan_for_test(w, cx));
            scan.update(cx, |v, cx| v.show_for_test(cx));
        }
    }),
    ("network-scan-asked", |ws, w, cx| {
        ws.open_nettools(w, cx);
        if let Some(v) = ws.nettools_page() {
            let scan = v.update(cx, |v, cx| v.scan_for_test(w, cx));
            scan.update(cx, |v, cx| v.ask_for_test(cx));
        }
    }),
    ("packet-capture", |ws, w, cx| {
        ws.open_nettools(w, cx);
        if let Some(v) = ws.nettools_page() {
            let page = v.update(cx, |v, cx| v.capture_for_test(w, cx));
            page.update(cx, |v, cx| v.show_for_test(false, cx));
        }
    }),
    ("packet-capture-saved", |ws, w, cx| {
        ws.open_nettools(w, cx);
        if let Some(v) = ws.nettools_page() {
            let page = v.update(cx, |v, cx| v.capture_for_test(w, cx));
            page.update(cx, |v, cx| v.show_for_test(true, cx));
        }
    }),
    ("file-server", |ws, w, cx| {
        ws.open_nettools(w, cx);
        if let Some(v) = ws.nettools_page() {
            v.update(cx, |v, cx| {
                v.show_servers(w, cx);
                v.serve_for_test()
                    .update(cx, |v, cx| v.show_for_test(false, cx));
            });
        }
    }),
    ("file-server-on", |ws, _, cx| {
        if let Some(v) = ws.nettools_page() {
            let v = v.read(cx).serve_for_test();
            v.update(cx, |v, cx| v.show_for_test(true, cx));
        }
    }),
    ("keys", |ws, w, cx| {
        // The mark of the file server's picture goes.
        if let Some(v) = ws.nettools_page() {
            let v = v.read(cx).serve_for_test();
            let end = myxterm_net_servers::Event::Ended(myxterm_net_servers::End::Stopped);
            v.update(cx, |v, cx| v.handle(end, cx));
        }
        ws.open_keys(w, cx)
    }),
    ("run-on", |ws, w, cx| ws.open_run_on(w, cx)),
    ("commander", |ws, w, cx| ws.open_commander(w, cx)),
    ("terminal", |ws, w, cx| {
        let out = b"$ ls -l\r\ntotal 2\r\n-rw-r--r-- 1 me me 120 notes.txt\r\n\x1b[32m$\x1b[0m ";
        let a = super::pane_menu_ui_tests::parked(out, cx);
        let b = super::pane_menu_ui_tests::parked(b"second pane\r\n$ ", cx);
        let pa = ws.wire_pane(a, None, w, cx);
        let pb = ws.wire_pane(b, None, w, cx);
        let tab = TermTab::new(next_tab_uid(cx), vec![pa, pb], 0, Layout::Columns);
        let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
        ws.activate(i, w, cx);
    }),
    ("terminal-pictures", |ws, w, cx| {
        // Six colours in bands, 180 by 72 dots, then Hebrew and Arabic between bars.
        let mut out = b"$ img2sixel flag.png\r\n\x1bPq".to_vec();
        for (n, rgb) in [
            "90;20;20", "90;60;10", "90;90;20", "20;70;30", "20;40;90", "60;30;80",
        ]
        .iter()
        .enumerate()
        {
            out.extend(format!("#{n};2;{rgb}#{n}!180~-#{n}!180~-").bytes());
        }
        out.extend("\x1b\\\r\n$ cat names.txt\r\n| שלום 123 abc | ok |\r\nسلام عليكم\r\nשם: \x1b[32mירוק\x1b[0m (3)\r\n$ ".bytes());
        crate::terminal_view::term_images::set(crate::app_settings::TermPictures::Everywhere);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let v = received(out, wait, cx);
        let pane = ws.wire_pane(v, None, w, cx);
        // What a real connection sends comes on a thread of its own.
        go.send(()).expect("the connection");
        std::thread::sleep(std::time::Duration::from_millis(300));
        let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
        ws.activate(i, w, cx);
    }),
    ("compose", |ws, w, cx| ws.open_compose(w, cx)),
    ("copy-mode", |ws, w, cx| {
        let out = b"$ ip -br address\r\neth0  UP  192.0.2.17/24 2001:db8::17/64\r\n$ git log --oneline -2\r\n5743623e Fix the build\r\n47c408e3 See https://example.org/issues/12\r\n$ tail /var/log/syslog\r\n";
        let pane =
            |ws: &mut Workspace, labels: bool, w: &mut Window, cx: &mut Context<Workspace>| {
                let v = super::pane_menu_ui_tests::parked(out, cx);
                v.update(cx, |v, cx| v.copy_mode_for_test(labels, cx));
                ws.wire_pane(v, None, w, cx)
            };
        let panes = vec![pane(ws, false, w, cx), pane(ws, true, w, cx)];
        let tab = TermTab::new(next_tab_uid(cx), panes, 0, Layout::Columns);
        let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
        ws.activate(i, w, cx);
    }),
    ("saved-searches", |ws, _, cx| {
        for f in [
            "env:prod kind:ssh",
            "folder:\"Demo hosts\" -env:lab",
            "is:favorite",
            "kind:rdp",
        ] {
            ws.set_filter(f.into(), cx);
            ws.toggle_saved_search(cx);
        }
        ws.set_filter("env:prod kind:ssh".into(), cx)
    }),
    ("notices", |ws, w, cx| {
        ws.set_filter(String::new(), cx);
        ws.saved_searches.clear();
        for i in 0..5 {
            ws.push_toast(
                format!("Session host{i}.example.net saved in Lab / Racks"),
                cx,
            );
        }
        ws.push_lasting_toast("The network folder with the sessions can't be written: changes are kept only until MyXterm quits.".into(), cx);
        ws.toasts.clear();
        ws.open_notices(w, cx)
    }),
    ("own-rules", |ws, w, cx| {
        ws.sheet = None;
        ws.highlight_rules = [
            ("BGP", "address"),
            ("customer-7", "warning"),
            ("flap(ping|ped)", "error"),
        ]
        .map(|(text, colour)| crate::app_settings::HighlightRule {
            text: text.into(),
            colour: colour.into(),
            pattern: text.contains('('),
            tell: colour != "warning",
        })
        .into();
        ws.open_own_rules_for_picture(w, cx)
    }),
    ("external-tools", |ws, w, cx| {
        ws.sheet = None;
        ws.external_tools = [
            ("Ping", "ping ${host}", true),
            ("Wireshark", "wireshark -k -f \"host ${host}\"", false),
            ("WinSCP", "winscp sftp://${user}@${host}:${port}/", false),
        ]
        .map(
            |(name, command, in_tab)| crate::app_settings::ExternalTool {
                name: name.into(),
                command: command.into(),
                in_tab,
            },
        )
        .into();
        let entry = Entry {
            name: "fw-edge-01".into(),
            host: "192.0.2.1".into(),
            environment: Some("prod".into()),
            ..Default::default()
        };
        ws.open_tools_for(entry, w, cx)
    }),
    ("add-many", |ws, w, cx| {
        ws.sheet = None;
        ws.open_add_many_for_picture(w, cx)
    }),
    ("type-clipboard", |ws, w, cx| {
        ws.sheet = None;
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
            "configure terminal\ninterface Gi0/1\n description uplink to core-sw-1\n no shutdown\nend".into(),
        ));
        ws.type_clipboard_for_picture(w, cx)
    }),
    ("port-lines", |ws, w, cx| {
        ws.sheet = None;
        ws.port_lines_for_picture(w, cx)
    }),
    ("palette", |ws, w, cx| {
        ws.sheet = None;
        ws.open_palette(w, cx)
    }),
    ("palette-find", |ws, w, cx| {
        ws.open_palette_with(palette_placeholder(), "file", w, cx)
    }),
    ("editor", |ws, w, cx| {
        ws.palette = None;
        ws.open_editor(None, Vec::new(), w, cx)
    }),
    ("editor-saved", |ws, w, cx| {
        let id = ws
            .store
            .as_ref()
            .and_then(|s| Some(s.entries().first()?.id.clone()));
        ws.open_editor(id, Vec::new(), w, cx)
    }),
    ("editor-telnet", |ws, w, cx| {
        let made = ws.store.as_mut().and_then(|s| {
            let first = |k| s.entries().iter().find(|e| e.kind == k).cloned();
            let gate = first(Kind::Ssh)?;
            let mut t = first(Kind::Telnet).unwrap_or_else(|| Entry {
                kind: Kind::Telnet,
                host: "192.0.2.7".into(),
                name: "sw-7".into(),
                ..Entry::default()
            });
            t.desktop.tunnel_via = Some(gate.id);
            t.id = String::new();
            s.add(t).ok()
        });
        ws.open_editor(made, Vec::new(), w, cx)
    }),
    ("paste-history", |ws, w, cx| {
        ws.editor = None;
        for t in [
            "systemctl status nginx --no-pager",
            "interface GigabitEthernet0/1\n description uplink to core\n no shutdown\n",
            "journalctl -u sshd --since today",
        ] {
            cx.default_global::<crate::terminal_view::Kept>()
                .0
                .keep(t.into());
        }
        ws.open_paste_history(w, cx)
    }),
    ("editor-picture", |ws, w, cx| {
        ws.paste_pick = None;
        ws.open_editor(None, Vec::new(), w, cx);
        // A picture of its own: bands of color, so that cuts and stretching show.
        let file = std::env::temp_dir().join("myxterm-editor-picture.png");
        let bands = |x: u32, y: u32| match (x / 80 + y / 80) % 3 {
            0 => image::Rgba([230, 60, 60, 255]),
            1 => image::Rgba([60, 160, 230, 255]),
            _ => image::Rgba([240, 220, 90, 255]),
        };
        let _ = image::RgbaImage::from_fn(960, 540, bands).save(&file);
        if let Some(ed) = &ws.editor {
            ed.update(cx, |ed, cx| ed.show_picture_for_test(file, cx));
        }
    }),
    ("editor-x11", |ws, w, cx| {
        ws.editor = None;
        ws.open_editor(None, Vec::new(), w, cx);
        if let Some(ed) = &ws.editor {
            ed.update(cx, |ed, cx| ed.show_x11_for_picture(cx));
        }
    }),
    ("menu-session", |ws, _, cx| {
        ws.editor = None;
        if let Some(id) = ws
            .store
            .as_ref()
            .and_then(|s| Some(s.entries().first()?.id.clone()))
        {
            ws.open_menu(
                MenuTarget::Session(id),
                gpui::point(px(120.0), px(240.0)),
                cx,
            )
        }
    }),
    ("import", |ws, w, cx| {
        ws.menu = None;
        ws.import_sessions(ImportSource::Other, w, cx)
    }),
    ("import-moba", |ws, w, cx| {
        ws.import_sessions(ImportSource::MobaXterm, w, cx)
    }),
    ("files", |ws, w, cx| {
        ws.tree.confirm = None;
        let key = super::close_guard_ui_tests::live_tab(ws, "web-1", None, cx);
        let i = ws.tab_index(key).expect("a tab");
        let files = crate::files_panel::panel_for_picture(cx);
        if let Tab::Terminal(t) = &mut ws.tabs[i] {
            t.pane_mut().files = Some(files);
            t.pane_mut().dock = Some(true);
        }
        ws.files_open = true;
        ws.activate(i, w, cx)
    }),
    ("kube-clusters", |ws, w, cx| {
        ws.kube_for_picture("clusters", w, cx)
    }),
    ("kube-pods", |ws, w, cx| ws.kube_for_picture("pods", w, cx)),
    ("kube-delete", |ws, w, cx| {
        ws.kube_for_picture("delete", w, cx)
    }),
    ("proxmox-servers", |ws, w, cx| {
        ws.virt_for_picture("servers", w, cx)
    }),
    ("proxmox-guests", |ws, w, cx| {
        ws.virt_for_picture("guests", w, cx)
    }),
    ("proxmox-certificate", |ws, w, cx| {
        ws.virt_for_picture("certificate", w, cx)
    }),
    ("tailscale", |ws, w, cx| ws.tailnet_for_picture(w, cx)),
    ("monitor", |ws, _, cx| {
        ws.toggle_side_panel(super::sidebar_history::Side::Monitor, cx)
    }),
    ("rdp-certificate-changed", |ws, w, cx| {
        changed_certificate(ws, None, false, w, cx)
    }),
    ("rdp-certificate-replace", |ws, w, cx| {
        changed_certificate(ws, None, true, w, cx)
    }),
    ("rdp-certificate-prod", |ws, w, cx| {
        changed_certificate(ws, Some("prod"), true, w, cx)
    }),
    ("rdp-old-cipher", |ws, w, cx| {
        rdp_tab(ws, None, w, cx).update(cx, |v, _| {
            v.connected_for_test(1024, 768);
            v.old_cipher_for_picture();
        });
    }),
    ("hosts-compact", |ws, _, cx| {
        ws.session_list = crate::app_settings::SessionList::Compact;
        cx.notify();
    }),
    ("recording", |ws, w, cx| {
        ws.toggle_side_panel(super::sidebar_history::Side::Monitor, cx);
        let v =
            super::pane_menu_ui_tests::parked(b"sw-1> show clock\r\n10:14:07 UTC\r\nsw-1> ", cx);
        // Demo mode records nothing by the command: the mark is drawn for a recording in the test's own folder.
        let to = crate::terminal_view::RecordTo {
            folder: std::env::temp_dir().join(format!("myxterm-picture-{}", std::process::id())),
            names: crate::session_log::names_for(v.read(cx).identity(), None, "sw-1"),
        };
        v.update(cx, |v, cx| v.start_recording(to, cx))
            .expect("records");
        let pane = ws.wire_pane(v, None, w, cx);
        let tab = TermTab::new(next_tab_uid(cx), vec![pane], 0, Layout::Columns);
        let i = ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
        ws.activate(i, w, cx);
    }),
    ("recordings-empty", |ws, w, cx| ws.open_recordings(w, cx)),
    ("recordings", |ws, w, cx| {
        let folder = myxterm_paths::recordings_dir().expect("a folder");
        std::fs::create_dir_all(&folder).expect("made");
        for (name, title, at) in [
            ("sw-core-1_2026-12-24_101407", "sw-core-1", 1_798_107_247),
            (
                "db-01_2026-12-25_220101",
                "db-01: a very long title that says what was done that night in the data centre, step by step",
                1_798_236_061,
            ),
            ("demo", "", 1_798_300_000),
        ] {
            let body = format!(
                "{{\"version\":2,\"width\":100,\"height\":24,\"timestamp\":{at},\"title\":\"{title}\"}}\n{REPLAYED}"
            );
            std::fs::write(folder.join(format!("{name}.cast")), body).expect("written");
        }
        std::fs::write(folder.join("broken.cast"), "nothing\n").expect("written");
        ws.open_recordings(w, cx);
    }),
    ("replay", |ws, w, cx| {
        let folder = myxterm_paths::recordings_dir().expect("a folder");
        ws.play_recording(folder.join("sw-core-1_2026-12-24_101407.cast"), w, cx);
        // The player is a real thread.
        std::thread::sleep(std::time::Duration::from_millis(600));
    }),
    ("replay-broken", |ws, w, cx| {
        let folder = myxterm_paths::recordings_dir().expect("a folder");
        ws.play_recording(folder.join("broken.cast"), w, cx);
        std::thread::sleep(std::time::Duration::from_millis(300));
    }),
    ("lock-setting-no-way", |ws, w, cx| {
        ws.open_settings_words("inactivity", w, cx)
    }),
    ("lock-setting", |ws, w, cx| {
        ws.lock_setting_for_picture();
        ws.open_settings_words("inactivity", w, cx)
    }),
    ("editor-logging", |ws, w, cx| {
        ws.open_editor(None, Vec::new(), w, cx);
        if let Some(ed) = &ws.editor {
            ed.update(cx, |ed, cx| ed.show_logging_for_picture(cx));
        }
    }),
    ("tray-setting", |ws, w, cx| {
        ws.open_settings_words("tray", w, cx)
    }),
    // A pinned tab, a group that is open and a folded one that hides a PROD tab.
    ("tab-groups", |ws, w, cx| {
        let keys = [
            ("jump", "lab"),
            ("web-1", "lab"),
            ("web-2", "lab"),
            ("db-1", "lab"),
            ("db-2", "prod"),
        ]
        .map(|(name, env)| super::close_guard_ui_tests::live_tab(ws, name, Some(env), cx));
        let at = |ws: &Workspace, n: usize| ws.tab_index(keys[n]).expect("open");
        ws.activate(at(ws, 1), w, cx);
        ws.toggle_pin(at(ws, 0), cx);
        for (first, name) in [(1, "Web"), (3, "Databases")] {
            ws.new_group(at(ws, first), w, cx);
            ws.end_group_rename(true, true, w, cx);
            let id = ws.groups.group_of(keys[first]).expect("grouped").id;
            ws.groups.rename(id, name);
            ws.join_group(at(ws, first + 1), id, cx);
            if first == 3 {
                ws.toggle_fold(id, cx);
            }
        }
    }),
    ("tab-list", |ws, _, cx| ws.set_tabs_side(true, cx)),
    // Last: nothing else is drawn any more.
    ("lock", |ws, _, cx| ws.lock_for_picture(false, cx)),
    ("lock-stuck", |ws, _, cx| ws.lock_for_picture(true, cx)),
];

/// What the recordings of the pictures play.
const REPLAYED: &str = concat!(
    "[0.0,\"o\",\"\\u001b[32mops@sw-core-1\\u001b[0m:~$ ls -l\\r\\n\"]\n",
    "[0.1,\"o\",\"total 2\\r\\n-rw-r--r-- 1 ops ops 120 notes.txt\\r\\ndrwxr-xr-x 2 ops ops  64 \\u001b[1;34mbackup\\u001b[0m\\r\\n\"]\n",
    "[0.2,\"o\",\"\\u001b[32mops@sw-core-1\\u001b[0m:~$ \"]\n",
    "[754.0,\"o\",\"exit\\r\\n\"]\n",
);

/// An RDP tab whose computer shows another certificate than the trusted one; `confirm`: the step that replaces it.
fn changed_certificate(
    ws: &mut Workspace,
    environment: Option<&str>,
    confirm: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    rdp_tab(ws, environment, window, cx).update(cx, |v, cx| {
        v.certificate_changed_for_picture(confirm, window, cx)
    });
}

/// An RDP tab in front, not connected.
fn rdp_tab(
    ws: &mut Workspace,
    environment: Option<&str>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> gpui::Entity<crate::rdp_view::RdpView> {
    let entry = myxterm_sessions::Entry {
        kind: myxterm_sessions::Kind::Rdp,
        id: "s-win-app".into(),
        name: "win-app-01".into(),
        host: "win-app-01.lab.example".into(),
        user: Some("LAB\\ann".into()),
        environment: environment.map(str::to_string),
        ..Default::default()
    };
    let view = cx.new(|cx| crate::rdp_view::RdpView::new(&entry, true, window, cx));
    let i = ws.push_tab(MAIN_STRIP, Tab::Rdp(view.clone()));
    ws.activate(i, window, cx);
    view
}

/// Starts itself again with a throw-away profile, so the user's sessions are never drawn.
#[test]
#[ignore = "draws pictures into MYXTERM_PICTURES"]
fn draw() {
    super::hosts_ui_tests::in_profile_with(
        "workspace::picture_tests::draw_child",
        &[("MYXTERM_DEMO", "1")],
    );
}

#[test]
#[ignore = "started by draw"]
fn draw_child() {
    super::hosts_ui_tests::profile(12);
    draw_these(PICTURES);
}

/// Draws `pictures` with the profile of the test.
pub(super) fn draw_these(pictures: &[(&str, Prepare)]) {
    let (mut cx, window) = open_headless();
    let only = var("MYXTERM_PICTURE_ONLY");
    let wanted = |name: &str| (only.iter()).all(|o| o.split(',').any(|w| name.starts_with(w)));
    for (name, prepare) in pictures.iter().filter(|p| wanted(p.0)) {
        window
            .update(&mut cx, |ws, w, cx| {
                // The last picture's sheet would lie over this one.
                ws.sheet = None;
                prepare(ws, w, cx);
            })
            .expect("prepare");
        cx.run_until_parked();
        shoot(&mut cx, window, name);
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// A window of the program that no screen shows, in the size, theme and language asked for.
pub(super) fn open_headless() -> (HeadlessAppContext, gpui::WindowHandle<Workspace>) {
    if let Some(l) = var("MYXTERM_PICTURE_LANG") {
        myxterm_l10n::install(myxterm_l10n::Lang::from_code(&l).expect("a language"));
    }
    let size = var("MYXTERM_PICTURE_SIZE")
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((1100.0, 720.0));
    let look = var("MYXTERM_PICTURE_THEME").map(|t| match t.as_str() {
        "light" => theme::Theme::Light,
        "dark" => theme::Theme::Dark,
        "graphite" => theme::Theme::Graphite,
        _ => theme::Theme::HighContrast,
    });
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_apple::AppleTextSystem::new()),
        Arc::new(crate::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        (cx.text_system().add_fonts(crate::assets::fonts())).expect("fonts");
    });
    let window = cx
        .open_window(gpui::size(px(size.0), px(size.1)), |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .expect("a window");
    if let Some(look) = look {
        theme::set_theme(look);
    }
    (cx, window)
}

fn frame(cx: &mut HeadlessAppContext, window: gpui::WindowHandle<Workspace>) {
    cx.update_window(window.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })
    .expect("draw");
    cx.run_until_parked();
}

/// Draws the window into `<name>.png` in MYXTERM_PICTURES, or in the temporary folder.
pub(super) fn shoot(
    cx: &mut HeadlessAppContext,
    window: gpui::WindowHandle<Workspace>,
    name: &str,
) {
    // The second frame has what the first one measured.
    frame(cx, window);
    frame(cx, window);
    let picture = cx.capture_screenshot(window.into()).expect("a picture");
    let to = std::env::var_os("MYXTERM_PICTURES")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let to = to.join(format!("{name}.png"));
    if var("MYXTERM_PICTURE_OPAQUE").is_none() {
        return picture.save(to).expect("save");
    }
    // For the App Store: no transparency, not even an empty channel for it.
    assert!(picture.pixels().all(|p| p.0[3] == 255), "{name}");
    let picture = image::DynamicImage::ImageRgba8(picture).into_rgb8();
    picture.save(to).expect("save");
}
