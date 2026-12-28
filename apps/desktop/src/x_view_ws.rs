//! Where the tabs with remote windows ([`crate::x_view`]) come from, and which of them is shown.

use super::{Entity, Tab, Workspace};
use crate::workspace::strips::MAIN_STRIP;
use crate::x_view::{Opened, XView, XViewEvent};
use futures::StreamExt as _;
use gpui::{Context, Window, prelude::*};

impl Workspace {
    /// From now on a new server opens a tab here, once a program has a window.
    pub(super) fn take_remote_windows(&mut self, cx: &mut Context<Self>) {
        let mut new = crate::x_view::opened();
        cx.spawn(async move |ws, cx| {
            while let Some(o) = new.next().await {
                // Each on its own: one without a window must not hold up the next.
                let ws = ws.clone();
                cx.spawn(async move |cx| {
                    if let Some(o) = o.first_window().await {
                        let _ = ws.update(cx, |ws, cx| {
                            ws.in_main(cx, |ws, window, cx| ws.open_remote_windows(o, window, cx));
                        });
                    }
                })
                .detach();
            }
        })
        .detach();
    }

    /// At the end of the tabs and in the background: a remote program asked for it, so the shown tab and the keyboard stay
    /// where they are.
    fn open_remote_windows(&mut self, o: Opened, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| XView::new(o, window, cx));
        let sub = self.hub_subscribe(&view, cx, |ws, v, ev: &XViewEvent, window, cx| match ev {
            XViewEvent::Close => {
                let id = v.entity_id();
                let at = ws
                    .tabs
                    .iter()
                    .position(|t| matches!(t, Tab::Remote(o) if o.entity_id() == id));
                if let Some(i) = at {
                    ws.request_close(vec![i], window, cx);
                }
            }
        });
        self._subs.push(sub);
        // The tab's title is that of the window in front.
        self._subs.push(cx.observe(&view, |_, _, cx| cx.notify()));
        self.push_tab(MAIN_STRIP, Tab::Remote(view));
        cx.notify();
    }

    /// Only the shown tab of a window copies pictures.
    pub(super) fn show_remote_windows(
        &mut self,
        strip: std::ops::Range<usize>,
        shown: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let views: Vec<(usize, Entity<XView>)> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, _)| strip.contains(i))
            .filter_map(|(i, t)| match t {
                Tab::Remote(v) => Some((i, v.clone())),
                _ => None,
            })
            .collect();
        for (i, v) in views {
            v.update(cx, |v, cx| v.set_visible(i == shown, window, cx));
        }
    }
}
