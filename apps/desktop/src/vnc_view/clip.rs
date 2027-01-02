//! Clipboard text of a VNC tab (PROTO-114), by the rules of the RDP tab (docs/design/RDP_CLIPBOARD.md): this computer's
//! text goes to the desktop that has the keyboard and asks for it; to a PROD one, and to a server that can't ask, only when
//! the user pastes or sends it; the desktop's text reaches this computer's clipboard only right after input in the tab.

use super::*;
use crate::rdp_view::{
    PROD_CONFIRM_WINDOW, ProdPaste, RemoteCopy, clipboard_is_secret, remote_copy, text_hash,
};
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
    /// Several lines for a PROD desktop wait for the second "Send clipboard" (hash, when).
    send: Option<(u64, Instant)>,
    /// "Western European letters only" was said.
    latin_said: bool,
    /// That others can read a paste was said, once for a connection.
    open_said: bool,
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

    /// The session lets a server that can't ask have the text with the keyboard. Never on PROD, and never where others
    /// can read it on the way (review REMOTE_DESKTOPS_CODE_R1 M3).
    fn sends_unasked(&self) -> bool {
        self.entry.desktop.clipboard_on_click
            && !self.prod
            && self.session.is_some()
            && !self.line_is_open()
    }

    /// Others on the way can read what crosses.
    fn line_is_open(&self) -> bool {
        self.path != Path::TunnelLoopback
            && (self.session.as_ref()).is_some_and(|s| s.sequence().unencrypted())
    }

    /// "Send clipboard" is offered: this server can't ask for the text.
    pub(super) fn can_send_text(&self) -> bool {
        self.clip.ready == Some(false) && self.clip_on() && self.input_on()
    }

    /// "Send clipboard": what a paste chord does, without the keys.
    pub(super) fn send_text(&mut self, cx: &mut Context<Self>) {
        if !self.can_send_text() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
            self.notice = Some((
                tr!("There is no text on this computer's clipboard.").into(),
                false,
            ));
            cx.notify();
            return;
        };
        let lines = text.trim_end().lines().count();
        if self.prod && lines > 1 {
            let (text, now) = (text_hash(&text), Instant::now());
            let asked = (self.clip.send.take())
                .is_some_and(|(t, at)| t == text && at.elapsed() <= PROD_CONFIRM_WINDOW);
            if !asked {
                self.clip.send = Some((text, now));
                self.notice = Some((
                    trn!(
                        safety,
                        n = lines,
                        one = "PROD host: choose Send clipboard again within 5 s to send {n} line to {host}.",
                        other = "PROD host: choose Send clipboard again within 5 s to send {n} lines to {host}.",
                        host = self.host
                    ),
                    true,
                ));
                cx.notify();
                return;
            }
        }
        // It may have been replaced on the desktop since it went there.
        (self.clip.offered, self.clip.echo) = (None, None);
        self.notice = None;
        self.offer_clipboard(true, cx);
        if self.clip.offered.is_some() {
            // The plate says it all the time; here it is about this very text (review REMOTE_DESKTOPS_CODE_R2).
            self.notice = Some(match self.line_is_open() {
                true => (
                    tr!(
                        safety,
                        "Clipboard text sent to {host} without encryption: others on the network can read it. Paste it there.",
                        host = self.host
                    ),
                    true,
                ),
                false => (
                    tr!(
                        "Clipboard text sent to {host}. Paste it there.",
                        host = self.host
                    ),
                    false,
                ),
            });
        }
        cx.notify();
    }

    /// Tells the desktop about this computer's text. `explicit`: the user pastes.
    pub(super) fn offer_clipboard(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let Some(asks) = self.clip.ready.filter(|_| self.clip_on()) else {
            return;
        };
        if !explicit && (self.prod || !(asks || self.sends_unasked())) {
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
        if !explicit && clipboard_is_secret() {
            // The server may ask for nothing until this is pasted.
            self.clip.offered = None;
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
        if self.clip.offered.is_some() && self.line_is_open() && !self.clip.open_said {
            self.clip.open_said = true;
            self.notice = Some((
                tr!(
                    safety,
                    "This connection isn't encrypted: others on the network can read what you paste on {host}.",
                    host = self.host
                ),
                true,
            ));
            cx.notify();
        }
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
        self.clip.open_said = false;
        if self.captured {
            self.offer_clipboard(false, cx);
        }
    }

    /// The server asks for the text it was told about: given only while this tab has the keyboard, and only that very text
    /// (on PROD: what went through [`Self::before_paste`]), not what came onto the clipboard since.
    pub(super) fn answer_need_text(&mut self, cx: &mut Context<Self>) {
        let text = (cx.read_from_clipboard().and_then(|i| i.text()))
            .filter(|t| {
                let h = Some(text_hash(t));
                self.captured && self.clip_on() && h != self.clip.echo && h == self.clip.offered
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
