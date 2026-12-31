//! "Earlier sharing" on the page (SRV-102): who asked, looked and had control, and when. In a file of its own that only
//! this user can read; in no backup, log or report.

use crate::nettools_view::{caption, form_row};
use crate::share_screen::Share;
use crate::theme::{c, color};
use crate::workspace::Workspace;
use gpui::{Context, div, prelude::*};
use myxterm_l10n::tr;
use myxterm_paths::store;
use myxterm_screen_share::history::{History, Unix, Visit};
use std::path::PathBuf;

/// Shown before "Show all" is pressed.
const FIRST: usize = 5;

#[derive(Default)]
pub(crate) struct Kept {
    history: History,
    /// `None`: nothing is written, because there is no place for it or the file there couldn't be read.
    file: Option<PathBuf>,
    loaded: bool,
    unsaved: bool,
    writing: bool,
    all: bool,
}

/// Where it is kept. `myxterm_paths::places` names it, too.
pub(crate) fn file() -> Option<PathBuf> {
    myxterm_paths::config_dir().map(|d| d.join("screen-sharing.txt"))
}

fn now() -> Unix {
    jiff::Timestamp::now().as_second()
}

fn at(t: Unix, format: &str) -> String {
    let t = jiff::Timestamp::from_second(t).ok();
    t.map(|t| {
        (t.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime(format))
        .to_string()
    })
    .unwrap_or_default()
}

/// `2026-12-31 17:20 – 17:45`
fn times(from: Unix, until: Option<Unix>) -> String {
    let from = at(from, "%Y-%m-%d %H:%M");
    match until {
        Some(u) => format!("{from} \u{2013} {}", at(u, "%H:%M")),
        None => format!("{from} \u{2013} ?"),
    }
}

/// What became of a guest, in words.
fn told(v: &Visit) -> String {
    if !v.looked {
        return tr!("wasn't let in").into();
    }
    if v.control.is_empty() {
        return tr!("only looked").into();
    }
    let one = |(a, b): &(Unix, Unix)| format!("{} \u{2013} {}", at(*a, "%H:%M"), at(*b, "%H:%M"));
    let when = v.control.iter().map(one).collect::<Vec<_>>().join(", ");
    tr!("had control: {when}", when = when)
}

impl Share {
    fn history(&mut self) -> &mut Kept {
        if !std::mem::replace(&mut self.kept.loaded, true) {
            let file = self.here.history();
            let read = file.as_deref().map(store::read);
            self.kept.file = file.filter(|_| matches!(read, Some(Ok(_))));
            let text = read.and_then(Result::ok).flatten().unwrap_or_default();
            self.kept.history = History::read(&String::from_utf8_lossy(&text));
        }
        &mut self.kept
    }

    /// Before a run: another MyXterm may have written meanwhile.
    pub(crate) fn read_again(&mut self) {
        if !self.kept.unsaved && !self.kept.writing {
            self.kept.loaded = false;
        }
        self.history();
    }

    /// After each change, and at the end.
    pub(crate) fn write_down(&mut self, cx: &mut Context<Self>) {
        self.history();
        let mut history = std::mem::take(&mut self.kept.history);
        let new = history.see(self.sharing(), now());
        self.kept.history = history;
        if new {
            self.save(cx);
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let k = &mut self.kept;
        k.unsaved = true;
        let Some(file) = k.file.clone().filter(|_| !k.writing) else {
            return;
        };
        k.writing = true;
        // One after the other, the newest last.
        cx.spawn(async move |this, cx| {
            loop {
                let text = this.update(cx, |s, _| {
                    let k = &mut s.kept;
                    k.writing = std::mem::take(&mut k.unsaved);
                    k.writing.then(|| k.history.text())
                });
                let Ok(Some(text)) = text else { return };
                let file = file.clone();
                let write = move || store::write_atomic(&file, text.as_bytes(), false);
                if let Err(e) = cx.background_executor().spawn(async move { write() }).await {
                    eprintln!("myxterm: earlier sharing: {e}"); // l10n: not-ui stderr log
                }
            }
        })
        .detach();
    }

    /// The person's press. Those who are here now stay.
    pub(crate) fn clear_earlier(&mut self, cx: &mut Context<Self>) {
        self.history().history.clear();
        self.save(cx);
        cx.notify();
    }

    /// Nothing before the first guest.
    pub(crate) fn earlier(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let k = self.history();
        if k.history.is_empty() {
            return None;
        }
        let more = !k.all && k.history.earlier().count() > FIRST;
        let most = if k.all { usize::MAX } else { FIRST };
        let mut list = div()
            .debug_selector(|| "share-earlier".into())
            .flex()
            .flex_col()
            .gap_1();
        for v in k.history.earlier().take(most) {
            let col = if v.control.is_empty() {
                color::TEXT_SECONDARY
            } else {
                color::TEXT
            };
            // Without a name for the program its address has to do.
            let whence = (v.program.as_ref())
                .map_or_else(|| v.ip.to_string(), |p| crate::share_bar::quoted(p.name()));
            list = list.child(div().text_color(c(col)).child(format!(
                "{} \u{b7} {whence} \u{b7} {}",
                times(v.from, v.until),
                told(v)
            )));
        }
        let buttons = div()
            .flex()
            .gap_2()
            .when(more, |d| {
                d.child(
                    Workspace::button("share-all", "", tr!(ctx = "share", "Show all"), false)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.kept.all = true;
                            cx.notify();
                        })),
                )
            })
            .child(
                Workspace::button("share-clear", "", tr!(ctx = "share", "Clear"), false)
                    .debug_selector(|| "share-clear".into())
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.clear_earlier(cx);
                    })),
            );
        Some(form_row(
            tr!(ctx = "network tools form", "Earlier sharing"),
            list.child(caption(tr!(
                "Kept on this computer only. A guest who had control can delete it."
            )))
            .child(buttons)
            .into_any_element(),
        ))
    }
}
