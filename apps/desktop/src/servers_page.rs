//! Network tools > Servers (SRV-001): one page for all built-in servers. Each kind is a run of its own, so one can go on
//! for a shift beside another for a quarter of an hour. While any listens the status bar says SERVING in every window.

use crate::nettools_serve::ServeView;
use crate::servers_ftp::FtpView;
use crate::servers_speed::SpeedServerView;
use crate::servers_ssh::SshView;
use crate::servers_stand::{self, ServeChanged, Served, chip};
use crate::servers_syslog::SyslogView;
use crate::servers_telnet::TelnetView;
use crate::share_screen::{self, Share};
use crate::theme::{c, color};
use gpui::{App, Context, Entity, EventEmitter, Window, div, prelude::*, px};
use myxterm_l10n::tr;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Files,
    Ssh,
    Ftp,
    Syslog,
    Speed,
    Telnet,
    Screen,
}

const PAGES: [Page; 7] = [
    Page::Files,
    Page::Ssh,
    Page::Ftp,
    Page::Syslog,
    Page::Speed,
    Page::Telnet,
    Page::Screen,
];

/// The App Store edition has no shell on this computer, so none for others. Sharing the screen is only where it is part
/// of the program.
fn pages() -> impl Iterator<Item = Page> {
    PAGES.into_iter().filter(|p| match p {
        Page::Telnet => !crate::edition::STORE,
        Page::Screen => share_screen::offered(),
        _ => true,
    })
}

impl Page {
    fn name(self) -> &'static str {
        match self {
            Page::Files => tr!(ctx = "built-in server", "Files (TFTP, HTTP)"),
            Page::Ssh => tr!(ctx = "built-in server", "SSH (SFTP, scp)"),
            Page::Ftp => "FTP",       // l10n: not-ui a protocol
            Page::Syslog => "Syslog", // l10n: not-ui a protocol
            Page::Speed => tr!(ctx = "built-in server", "Speed test (iperf3)"),
            Page::Telnet => tr!(ctx = "built-in server", "Telnet (a shell)"),
            Page::Screen => tr!(ctx = "built-in server", "This screen (VNC)"),
        }
    }
}

/// What the window's mark says.
pub struct Serving {
    pub at: String,
    /// Others can reach it, not only this computer.
    pub on_a_network: bool,
    /// Whoever signs in controls this computer: how many do now.
    pub shell: Option<usize>,
}

pub struct ServersView {
    page: Page,
    files: Entity<ServeView>,
    ssh: Entity<SshView>,
    ftp: Entity<FtpView>,
    syslog: Entity<SyslogView>,
    speed: Entity<SpeedServerView>,
    telnet: Entity<TelnetView>,
    screen: Entity<Share>,
}

impl EventEmitter<ServeChanged> for ServersView {}

fn lines<V: Served>(v: &Entity<V>, cx: &App) -> Vec<(String, bool)> {
    let v = v.read(cx);
    let open = &v.stand().open;
    let one = |at: &myxterm_net_servers::At| (v.address(at), !at.addr.ip().is_loopback());
    open.iter().map(one).collect()
}

fn kinds<V: Served>(v: &Entity<V>, cx: &App) -> Vec<&'static str> {
    let mut all: Vec<_> = (v.read(cx).stand().open.iter())
        .map(|at| at.kind.name())
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

impl ServersView {
    pub fn new(cx: &mut Context<Self>) -> ServersView {
        let files = cx.new(ServeView::new);
        cx.subscribe(&files, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        let ssh = cx.new(SshView::new);
        cx.subscribe(&ssh, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        let ftp = cx.new(FtpView::new);
        cx.subscribe(&ftp, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        let syslog = cx.new(SyslogView::new);
        cx.subscribe(&syslog, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        let speed = cx.new(SpeedServerView::new);
        cx.subscribe(&speed, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        let telnet = cx.new(TelnetView::new);
        cx.subscribe(&telnet, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        let screen = cx.new(Share::new);
        // With the page goes the sharing. It is kept until all is let go: its last steps call our windows back.
        cx.on_release(|v, cx| {
            let screen = v.screen.clone();
            screen.read(cx).stop();
            cx.spawn(async move |cx| {
                while screen.read_with(cx, |s, _| s.running()) {
                    let wait = std::time::Duration::from_millis(100);
                    cx.background_executor().timer(wait).await;
                }
            })
            .detach();
        })
        .detach();
        cx.subscribe(&screen, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        ServersView {
            page: Page::Files,
            files,
            ssh,
            ftp,
            syslog,
            speed,
            telnet,
            screen,
        }
    }

    fn changed(cx: &mut Context<Self>) {
        cx.emit(ServeChanged);
        cx.notify();
    }

    fn open_at(&self, page: Page, cx: &App) -> Vec<(String, bool)> {
        match page {
            Page::Files => lines(&self.files, cx),
            Page::Ssh => lines(&self.ssh, cx),
            Page::Ftp => lines(&self.ftp, cx),
            Page::Syslog => lines(&self.syslog, cx),
            Page::Speed => lines(&self.speed, cx),
            Page::Telnet => lines(&self.telnet, cx),
            Page::Screen => (self.screen.read(cx).address())
                .map(|at| (format!("vnc://{at}"), false))
                .into_iter()
                .collect(),
        }
    }

    pub fn serving(&self, cx: &App) -> Option<Serving> {
        let all: Vec<_> = (PAGES.iter()).flat_map(|p| self.open_at(*p, cx)).collect();
        let telnet = self.telnet.read(cx).guests_in_control();
        let ssh = self.ssh.read(cx).guests_in_control();
        (!all.is_empty()).then(|| Serving {
            shell: match (telnet, ssh) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
            },
            on_a_network: all.iter().any(|(_, far)| *far),
            at: (all.into_iter().map(|(at, _)| at).collect::<Vec<_>>()).join("  "),
        })
    }

    pub fn kinds(&self, cx: &App) -> Vec<&'static str> {
        [
            kinds(&self.files, cx),
            kinds(&self.ssh, cx),
            kinds(&self.ftp, cx),
            kinds(&self.syslog, cx),
            kinds(&self.speed, cx),
            kinds(&self.telnet, cx),
        ]
        .concat()
    }

    pub fn running(&self, cx: &App) -> bool {
        self.files.read(cx).stand().running()
            || self.ssh.read(cx).stand().running()
            || self.ftp.read(cx).stand().running()
            || self.syslog.read(cx).stand().running()
            || self.speed.read(cx).stand().running()
            || self.telnet.read(cx).stand().running()
            || self.screen.read(cx).running()
    }

    /// Transfers with devices going on: closing the tab would break them off.
    pub fn busy(&self, cx: &App) -> usize {
        self.files.read(cx).busy()
            + self.ssh.read(cx).busy()
            + self.ftp.read(cx).busy()
            + self.speed.read(cx).busy()
            + self.telnet.read(cx).guests_in_control().unwrap_or(0)
            + self.ssh.read(cx).guests_in_control().unwrap_or(0)
    }

    /// Received messages that are nowhere but in the page.
    pub fn unsaved(&self, cx: &App) -> usize {
        self.syslog.read(cx).unsaved()
    }

    pub fn shown(&mut self, cx: &mut Context<Self>) {
        match self.page {
            Page::Files => self.files.update(cx, servers_stand::shown),
            Page::Ssh => self.ssh.update(cx, servers_stand::shown),
            Page::Ftp => self.ftp.update(cx, servers_stand::shown),
            Page::Syslog => self.syslog.update(cx, servers_stand::shown),
            Page::Speed => self.speed.update(cx, servers_stand::shown),
            Page::Telnet => self.telnet.update(cx, servers_stand::shown),
            Page::Screen => {}
        }
    }

    /// The window goes: nothing listens without a sign of it.
    pub fn stop_all(&self, cx: &App) {
        self.files.read(cx).stand().stop();
        self.ssh.read(cx).stand().stop();
        self.ftp.read(cx).stand().stop();
        self.syslog.read(cx).stand().stop();
        self.speed.read(cx).stand().stop();
        self.telnet.read(cx).stand().stop();
        self.screen.read(cx).stop();
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn syslog_for_test(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Syslog;
        self.syslog.update(cx, |v, cx| v.show_for_test(cx));
        cx.notify();
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn ssh_for_test(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Ssh;
        self.ssh.update(cx, |v, cx| v.show_for_test(true, cx));
        cx.notify();
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn shell_over_ssh_for_test(&mut self, cx: &mut Context<Self>) {
        self.ssh_for_test(cx);
        self.ssh.update(cx, |v, _| v.shell_for_test());
        assert_eq!(self.serving(cx).expect("it listens").shell, Some(1));
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn telnet_for_test(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Telnet;
        self.telnet.update(cx, |v, cx| v.show_for_test(cx));
        cx.notify();
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn none_for_test(&mut self, cx: &mut Context<Self>) {
        let end = || myxterm_net_servers::Event::Ended(myxterm_net_servers::End::Stopped);
        self.files.update(cx, |v, cx| v.handle(end(), cx));
        self.ssh
            .update(cx, |v, cx| servers_stand::handle(v, end(), cx));
        self.ftp
            .update(cx, |v, cx| servers_stand::handle(v, end(), cx));
        self.syslog
            .update(cx, |v, cx| servers_stand::handle(v, end(), cx));
        self.telnet
            .update(cx, |v, cx| servers_stand::handle(v, end(), cx));
    }

    #[cfg(test)]
    pub(crate) fn files_for_test(&self) -> Entity<ServeView> {
        self.files.clone()
    }
}

impl Render for ServersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut kinds = div().flex().flex_wrap().gap_2();
        for (i, p) in pages().enumerate() {
            let on = !self.open_at(p, cx).is_empty();
            kinds = kinds.child(
                chip(("srv-kind", i), p == self.page, p.name())
                    .when(on, |d| {
                        d.child(
                            div()
                                .size(px(8.0))
                                .flex_none()
                                .rounded_full()
                                .bg(c(color::WARN)),
                        )
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.page = p;
                        v.shown(cx);
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(kinds)
            .map(|d| match self.page {
                Page::Files => d.child(self.files.clone()),
                Page::Ssh => d.child(self.ssh.clone()),
                Page::Ftp => d.child(self.ftp.clone()),
                Page::Syslog => d.child(self.syslog.clone()),
                Page::Speed => d.child(self.speed.clone()),
                Page::Telnet => d.child(self.telnet.clone()),
                Page::Screen => d.child(self.screen.clone()),
            })
    }
}
