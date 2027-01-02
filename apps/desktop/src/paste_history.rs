//! "Paste history…" (TERM-118): a list of what was pasted into terminals lately; a pick is pasted into the terminal it
//! was opened from, through the same checks as every paste.

use super::*;
use crate::list_picker::{ListPicker, PickItem, PickerEvent};
use crate::terminal_view::Kept;
use myxterm_suggest::pastes;
use std::sync::Arc;

const FORGET: &str = "forget";

pub(super) struct PastePick {
    /// The window it is drawn in.
    pub(super) win: strips::WinId,
    pub(super) picker: Entity<ListPicker>,
    /// The terminal it was opened from.
    view: Entity<TerminalView>,
    /// As listed: a paste that comes meanwhile never changes what a row stands for.
    texts: Vec<Arc<str>>,
    _sub: Subscription,
}

fn rows(texts: &[Arc<str>]) -> Vec<PickItem> {
    let row =
        |id: String, label: String, detail: Option<String>, icon: Option<&'static str>| PickItem {
            id: id.into(),
            label: label.into(),
            detail: detail.map(Into::into),
            swatch: None,
            font: None,
            icon: icon.map(Into::into),
            words: None,
        };
    let mut out: Vec<_> = (texts.iter().enumerate())
        .map(|(i, t)| {
            let (first, more) = pastes::row(t);
            let more =
                (more > 0).then(|| trn!(n = more, one = "{n} more line", other = "{n} more lines"));
            row(i.to_string(), first, more, None)
        })
        .collect();
    if !texts.is_empty() {
        let forget = tr!("Forget these texts").to_string();
        out.push(row(FORGET.into(), forget, None, Some("trash")));
    }
    out
}

impl Workspace {
    /// AUTO-102, "Compose text…": in the focused terminal (compose.rs).
    pub(super) fn open_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.palette = None;
        let view = match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => t.panes.get(t.focused).map(|p| p.view.clone()),
            _ => None,
        };
        let why = match view {
            Some(v) => v.update(cx, |v, cx| v.compose(window, cx)).err(),
            None => Some(tr!("Compose text opens on a terminal tab.")),
        };
        if let Some(why) = why {
            self.info = Some(why.to_owned());
        }
        cx.notify();
    }

    pub(super) fn open_paste_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.palette = None;
        let view = match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => t.panes.get(t.focused).map(|p| p.view.clone()),
            _ => None,
        };
        let Some(view) = view else {
            self.banner = Some(tr!("Paste history opens on a terminal tab.").to_owned());
            cx.notify();
            return;
        };
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let texts: Vec<Arc<str>> = cx
            .try_global::<Kept>()
            .map_or(Vec::new(), |k| k.0.iter().cloned().collect());
        let items = rows(&texts);
        let picker = cx.new(|cx| {
            let name = tr!(ctx = "list name", "Paste history");
            let mut p = ListPicker::new(name, items, "".into(), true, cx);
            let note = if texts.is_empty() {
                tr!("Nothing yet. What you paste into terminals appears here, except passwords.")
            } else {
                tr!("Kept until you quit MyXterm, never on disk.")
            };
            p.set_status(Some(note.into()), cx);
            p
        });
        let sub = self.hub_subscribe(&picker, cx, |ws, _, ev: &PickerEvent, window, cx| {
            let Some(p) = ws.paste_pick.take() else {
                return;
            };
            let had = p.picker.read(cx).has_focus(window, cx);
            ws.list_closed(had, Some(&p.view), window, cx);
            let PickerEvent::Picked(id) = ev else {
                return;
            };
            if id.as_ref() == FORGET {
                cx.default_global::<Kept>().0.clear();
            } else if let Some(t) = id.parse().ok().and_then(|i: usize| p.texts.get(i)) {
                let done = p.view.update(cx, |v, cx| v.insert_command(t, cx));
                if done.is_ok() {
                    ws.show_pane(&p.view, window, cx);
                }
                ws.info = done.err().map(str::to_owned).or(ws.info.take());
            }
        });
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        self.paste_pick = Some(PastePick {
            win,
            picker,
            view,
            texts,
            _sub: sub,
        });
        cx.notify();
    }

    pub(super) fn paste_picker_box(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.paste_pick.as_ref().filter(|p| p.win == win)?;
        let x = (window.viewport_size().width - px(crate::list_picker::WIDTH)) / 2.0;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(x, px(96.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(p.picker.clone()),
            )
            .with_priority(2),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_the_first_line_and_the_last_row_forgets_them() {
        let r = rows(&["ls -la\n".into(), "a\nb\nc\n".into()]);
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].label.as_ref(), &r[0].detail), ("ls -la", &None));
        assert_eq!(r[1].detail.as_deref(), Some("2 more lines"));
        assert_eq!(r[2].id.as_ref(), FORGET);
        assert!(rows(&[]).is_empty());
    }
}
