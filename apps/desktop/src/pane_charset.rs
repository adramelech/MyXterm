//! What a pane's session says to its device and hears from it (TERM-016): the character set, and what Backspace,
//! Delete and the function keys send. The work is `myxterm_terminal`'s; here are the saved session's choice and the word about input that
//! was held back.

use super::*;
use myxterm_sessions::terminal::FunctionKeys;
use myxterm_terminal::charset::Charset;
use myxterm_terminal::keys::FunctionKeys as Codes;

impl TerminalView {
    /// The text comes from the other side: a program on this computer, tmux and mosh speak UTF-8.
    pub(super) fn is_device(&self) -> bool {
        self.tmux.is_none()
            && matches!(
                self.identity,
                Identity::Ssh(_) | Identity::Telnet { .. } | Identity::Serial { .. }
            )
    }

    /// The saved session's choices, or this pane's own, count for the running session, and for the one after a reconnect.
    pub(super) fn apply_device(&mut self, cx: &mut Context<Self>) {
        let device = self.is_device();
        let o = &self.options;
        let saved = || o.charset.as_deref().and_then(Charset::named);
        let charset = (self.look.charset.or_else(saved))
            .filter(|_| device)
            .unwrap_or_default();
        self.session
            .set_device_keys(myxterm_terminal::keys::DeviceKeys {
                backspace_is_ctrl_h: o.backspace_ctrl_h && device,
                delete_is_del: o.delete_del && device,
                function: match o.function_keys {
                    FunctionKeys::Vt220 if device => Codes::Vt220,
                    FunctionKeys::Linux if device => Codes::Linux,
                    FunctionKeys::Sco if device => Codes::Sco,
                    _ => Codes::Xterm,
                },
            });
        if !self.session.set_charset(charset) {
            // Windows' own ssh runs in a console that turns everything into UTF-8 before MyXterm sees it.
            let text = myxterm_l10n::tr!(
                "{charset} works with the built-in SSH engine only: Edit session \u{2192} Advanced SSH.",
                charset = charset.label()
            );
            self.add_note(NoteLevel::Warn, text, cx);
        }
    }

    /// After input went to the session: if it was held back, because the session's character set has no code for a
    /// character, the pane says so. Whether it was.
    pub(super) fn tell_unsent(&mut self, cx: &mut Context<Self>) -> bool {
        match self.session.take_unsent() {
            Some(c) => {
                self.note_unsent(c, cx);
                true
            }
            None => false,
        }
    }

    pub(super) fn note_unsent(&mut self, c: char, cx: &mut Context<Self>) {
        let text = myxterm_l10n::tr!(
            "Not sent: {charset}, this session's character set, has no \u{201c}{character}\u{201d}. Change it under Edit session \u{2192} Terminal.",
            charset = self.session.charset().label(),
            character = c
        );
        self.add_note(NoteLevel::Warn, text, cx);
    }
}
