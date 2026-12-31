//! Network tools > Servers (SRV-001): one page for all built-in servers. Each kind is a run of its own, so one can go on
//! for a shift beside another for a quarter of an hour. While any listens the status bar says SERVING in every window.

use crate::nettools_serve::ServeView;
use crate::servers_stand::{self, ServeChanged, Served, chip};
use crate::theme::{c, color};
use gpui::{App, Context, Entity, EventEmitter, Window, div, prelude::*, px};
use myxterm_l10n::tr;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Files,
}

const PAGES: [Page; 1] = [Page::Files];

impl Page {
    fn name(self) -> &'static str {
        match self {
            Page::Files => tr!(ctx = "built-in server", "Files (TFTP, HTTP)"),
        }
    }
}

/// What the window's mark says.
pub struct Serving {
    pub at: String,
    /// Others can reach it, not only this computer.
    pub on_a_network: bool,
}

pub struct ServersView {
    page: Page,
    files: Entity<ServeView>,
}

impl EventEmitter<ServeChanged> for ServersView {}

fn lines<V: Served>(v: &Entity<V>, cx: &App) -> Vec<(String, bool)> {
    let open = &v.read(cx).stand().open;
    let one = |at: &myxterm_net_servers::At| (V::address(at), !at.addr.ip().is_loopback());
    open.iter().map(one).collect()
}

impl ServersView {
    pub fn new(cx: &mut Context<Self>) -> ServersView {
        let files = cx.new(ServeView::new);
        cx.subscribe(&files, |_, _, _: &ServeChanged, cx| Self::changed(cx))
            .detach();
        ServersView {
            page: Page::Files,
            files,
        }
    }

    fn changed(cx: &mut Context<Self>) {
        cx.emit(ServeChanged);
        cx.notify();
    }

    fn open_at(&self, page: Page, cx: &App) -> Vec<(String, bool)> {
        match page {
            Page::Files => lines(&self.files, cx),
        }
    }

    pub fn serving(&self, cx: &App) -> Option<Serving> {
        let all: Vec<_> = (PAGES.into_iter())
            .flat_map(|p| self.open_at(p, cx))
            .collect();
        (!all.is_empty()).then(|| Serving {
            on_a_network: all.iter().any(|(_, far)| *far),
            at: (all.into_iter().map(|(at, _)| at).collect::<Vec<_>>()).join("  "),
        })
    }

    pub fn running(&self, cx: &App) -> bool {
        self.files.read(cx).stand().running()
    }

    /// Transfers with devices going on: closing the tab would break them off.
    pub fn busy(&self, cx: &App) -> usize {
        self.files.read(cx).busy()
    }

    pub fn shown(&mut self, cx: &mut Context<Self>) {
        match self.page {
            Page::Files => self.files.update(cx, servers_stand::shown),
        }
    }

    /// The window goes: nothing listens without a sign of it.
    pub fn stop_all(&self, cx: &App) {
        self.files.read(cx).stand().stop();
    }

    #[cfg(test)]
    pub(crate) fn files_for_test(&self) -> Entity<ServeView> {
        self.files.clone()
    }
}

impl Render for ServersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut kinds = div().flex().flex_wrap().gap_2();
        for (i, p) in PAGES.into_iter().enumerate() {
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
            })
    }
}
