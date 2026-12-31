//! Clipboard text of a VNC tab (PROTO-114), by the rules of the RDP tab (docs/design/RDP_CLIPBOARD.md): this computer's
//! text goes to the desktop that has the keyboard, to a PROD one only when the user pastes; the desktop's text reaches
//! this computer's clipboard only right after input in the tab.

use super::*;
use crate::rdp_view::{PROD_CONFIRM_WINDOW, ProdPaste, RemoteCopy, remote_copy, text_hash};
use myxterm_l10n::trn;
use myxterm_vnc::proto::ClipText;
use zeroize::Zeroizing;

/// One connection's clipboard.
#[derive(Default)]
pub(super) struct Clip {
    /// The helper takes text; `true`: the server asks for it when somebody pastes there.
    ready: Option<bool>,
    /// The text last offered or sent (hash).
    offered: Option<u64>,
    /// The text last taken from the desktop (hash): never offered back.
    echo: Option<u64>,
    /// Text the desktop copied while nobody worked in the tab.
    held: Option<Zeroizing<String>>,
    paste: Option<ProdPaste>,
    /// "Western European letters only" was said.
    latin_said: bool,
}

/// Paste in the desktop: Ctrl+V, Ctrl+Shift+V, ⌘V (the desktop of a Mac) or Shift+Insert.
pub(super) fn is_paste(k: &Keystroke) -> bool {
    let m = &k.modifiers;
    match k.key.as_str() {
        "v" => (m.control || m.platform) && !m.alt,
        "insert" => m.shift && !m.control && !m.alt && !m.platform,
        _ => false,
    }
}

impl VncView {
    /// What the session says, as far as Settings allow it: shared unless it is PROD.
    pub(super) fn clip_wanted(&self) -> bool {
        crate::rdp_view::clipboard_allowed() && self.entry.desktop.clipboard.unwrap_or(!self.prod)
    }

    /// Text may cross on this connection now: a session that became PROD stops at once.
    fn clip_on(&self) -> bool {
        self.clip.ready.is_some() && self.clip_wanted()
    }

    /// Tells the desktop about this computer's text. `explicit`: the user pastes.
    pub(super) fn offer_clipboard(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let Some(asks) = self.clip.ready.filter(|_| self.clip_on()) else {
            return;
        };
        if self.prod && !explicit {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
            return;
        };
        let h = Some(text_hash(&text));
        // A server that can't ask has it already.
        if h == self.clip.echo || (h == self.clip.offered && !(explicit && asks)) {
            return;
        }
        let Some(text) = ClipText::new(text) else {
            if explicit {
                self.notice = Some((
                    tr!("The clipboard holds more than 1 MB of text: it wasn't offered to the remote.")
                        .into(),
                    true,
                ));
            }
            return;
        };
        self.clip.offered = h;
        if let Some(s) = &mut self.session {
            match asks {
                true => s.clipboard_available(),
                false => s.clipboard_text(Some(text)),
            }
            let _ = self.drain.unbounded_send(());
        }
    }

    /// Runs before a paste chord goes to the desktop. False: hold it back (several lines for PROD, first press).
    pub(super) fn before_paste(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.clip_on() {
            return true;
        }
        let text = cx.read_from_clipboard().and_then(|i| i.text());
        if let Some(t) = text.filter(|t| self.prod && t.trim_end().contains('\n')) {
            let text = text_hash(&t);
            let now = Instant::now();
            let asked = (self.clip.paste.as_mut())
                .filter(|p| p.text == text && p.at.elapsed() <= PROD_CONFIRM_WINDOW);
            // The keys still down from the press that asked are no answer (BUG-241).
            let answered = asked.map(|p| p.again.pressed(now));
            if answered == Some(false) {
                return false;
            }
            if answered.is_none() {
                let lines = t.trim_end().lines().count();
                self.clip.paste = Some(ProdPaste {
                    text,
                    at: now,
                    again: crate::held_key::Again::new(now),
                });
                self.notice = Some((
                    trn!(
                        safety,
                        n = lines,
                        one = "PROD host: press paste again within 5 s to paste {n} line into {host}.",
                        other = "PROD host: press paste again within 5 s to paste {n} lines into {host}.",
                        host = self.host
                    ),
                    true,
                ));
                cx.notify();
                return false;
            }
            self.clip.paste = None;
            self.notice = None;
        }
        self.offer_clipboard(true, cx);
        true
    }

    pub(super) fn paste_keys_released(&mut self) {
        if let Some(p) = &mut self.clip.paste {
            p.again.released();
        }
    }

    pub(super) fn clip_ready(&mut self, asks: bool, cx: &mut Context<Self>) {
        self.clip.ready = Some(asks);
        self.clip.offered = None;
        if self.captured {
            self.offer_clipboard(false, cx);
        }
    }

    /// The server asks for the text it was told about: given only while this tab has the keyboard, and to a PROD desktop
    /// only the very text that went through [`Self::before_paste`].
    pub(super) fn answer_need_text(&mut self, cx: &mut Context<Self>) {
        let text = (cx.read_from_clipboard().and_then(|i| i.text()))
            .filter(|t| {
                let h = Some(text_hash(t));
                self.captured
                    && self.clip_on()
                    && h != self.clip.echo
                    && (!self.prod || h == self.clip.offered)
            })
            .and_then(ClipText::new);
        if let Some(s) = &mut self.session {
            s.clipboard_text(text);
            let _ = self.drain.unbounded_send(());
        }
    }

    pub(super) fn remote_text(&mut self, text: &ClipText, cx: &mut Context<Self>) {
        // A server may say what it was just given.
        if !self.clip_on() || Some(text_hash(text.expose())) == self.clip.offered {
            return;
        }
        self.clip.offered = None;
        let since = self.last_input.map(|t| t.elapsed());
        match remote_copy(self.captured, since) {
            RemoteCopy::Write => self.copy_remote(text.expose().to_string(), cx),
            RemoteCopy::Hold => {
                self.clip.held = Some(Zeroizing::new(text.expose().to_string()));
            }
        }
    }

    pub(super) fn remote_text_too_long(&mut self) {
        if self.clip_on() {
            self.notice = Some((
                tr!("The remote copied more than 1 MB of text: it wasn't transferred.").into(),
                true,
            ));
        }
    }

    pub(super) fn text_not_sent(&mut self) {
        self.clip.offered = None;
        if !std::mem::replace(&mut self.clip.latin_said, true) {
            self.notice = Some((
                tr!("This VNC server takes Western European letters only, so the text on your clipboard wasn't sent. \u{201c}Type clipboard as keys\u{201d} types it instead.")
                    .into(),
                true,
            ));
        }
    }

    fn copy_remote(&mut self, text: String, cx: &mut Context<Self>) {
        self.clip.held = None;
        self.clip.echo = Some(text_hash(&text));
        self.clip.offered = None;
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    /// The desktop copied something that waits for a click.
    pub(super) fn holds_text(&self) -> bool {
        self.clip.held.is_some() && self.clip_on()
    }

    pub(super) fn copy_held(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.clip.held.take() {
            self.copy_remote(t.to_string(), cx);
        }
        self.menu = None;
        cx.notify();
    }
}
