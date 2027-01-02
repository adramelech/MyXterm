//! A link in an SSH tab whose answer goes to a port of the server itself (SSH-113): the card of the link offers to bring
//! it there, and a plate in the pane says while the port is open. What opens and closes the port is
//! `sign_in_back_ws.rs`. Nothing here is drawn or offered by output alone: a card comes up when the person opens a link.

use super::*;
use myxterm_l10n::tr;
use myxterm_sign_in_back::{Family, Wait, waits_on};
use myxterm_terminal::links::Why;

/// On the card of a link: what a command on the server waits for.
#[derive(Debug, Clone)]
pub(super) struct Offer {
    wait: Wait,
    can: Can,
    /// The program marked it as a link (OSC 8): without the offer the click opens it at once, as ever.
    opens: bool,
}

/// Whether the tab has a connection that can carry it. The workspace says so right after the card came up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Can {
    Asked,
    Yes,
    /// Only the built-in engine could.
    No,
}

/// What a press on the card asks for. No `Debug`: the whole link is in it.
#[derive(Clone)]
pub struct Bring {
    pub uri: String,
    pub wait: Wait,
    /// Open the link here, too.
    pub open: bool,
}

/// What the pane says about it, over the grid: no terminal gets another size for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Plate {
    Open {
        port: u16,
        host: String,
        /// The time of day when it closes at the latest.
        until: String,
        /// Why the last request got no answer.
        refused: Option<String>,
    },
    /// The port is closed, or never opened. Goes with the next key.
    Said { text: String, err: bool },
}

impl TerminalView {
    /// What `uri` waits for on the server of this pane. Nothing where a click would not simply open it: an address that
    /// hides or contradicts its host gets no second button (review A6).
    pub(super) fn offer(&self, uri: &str, action: &LinkAction) -> Option<Offer> {
        let plain = matches!(
            action,
            LinkAction::Open | LinkAction::Confirm(Why::PlainText)
        );
        // In a container the command's loopback is the container's own.
        let there =
            matches!(self.identity, Identity::Ssh(_)) && self.identity.container().is_none();
        if !plain || !there || self.exited {
            return None;
        }
        let wait = waits_on(uri)?;
        Some(Offer {
            wait,
            can: Can::Asked,
            opens: *action == LinkAction::Open,
        })
    }

    /// The card is up with an offer: the workspace knows whether this tab's connection can carry it.
    pub(super) fn offer_shown(&self, cx: &mut Context<Self>) {
        if self.link_card.as_ref().is_some_and(|c| c.back.is_some()) {
            cx.emit(TerminalEvent::LinkWaits);
        }
    }

    pub(crate) fn offer_ready(&mut self, cx: &mut Context<Self>) {
        if let Some(o) = self.link_card.as_mut().and_then(|c| c.back.as_mut()) {
            o.can = Can::Yes;
            // The rows are new: a press that was meant for the card before them chooses nothing.
            self.link_armed_at = Some(std::time::Instant::now());
            cx.notify();
        }
    }

    /// Nothing can carry it. `at_once`: still in the click, so a link that the program marked opens as ever. Later
    /// nothing opens by itself. `lacks`: the tab's own `ssh` shares no connection, and the card says what would help, also
    /// at once: on Windows that is known in the click.
    pub(crate) fn offer_none(&mut self, at_once: bool, lacks: bool, cx: &mut Context<Self>) {
        let Some(card) = self.link_card.as_mut() else {
            return;
        };
        let opens = at_once && !lacks && card.back.as_ref().is_some_and(|o| o.opens);
        match &mut card.back {
            Some(o) if lacks => o.can = Can::No,
            back => *back = None,
        }
        if opens && let Some(card) = self.link_card.take() {
            cx.open_url(&card.uri);
        }
        cx.notify();
    }

    /// Why the card of this link has no way to the server, where the person can change that.
    pub(super) fn offer_lacks(&self) -> Option<String> {
        let o = self.link_card.as_ref()?.back.as_ref()?;
        (o.can == Can::No).then(|| {
            tr!(
                safety,
                "This link leads back to port {port} of {host}. To bring it there, this tab needs the built-in SSH engine. It opens in your browser:",
                port = o.wait.port,
                host = self.host_name()
            )
        })
    }

    /// What the card's link waits for, pressed or not.
    pub(crate) fn offer_for(&self) -> Option<&Wait> {
        Some(&self.link_card.as_ref()?.back.as_ref()?.wait)
    }

    /// The card's offer, once it can be pressed.
    pub(super) fn offered(&self) -> Option<&Wait> {
        let o = self.link_card.as_ref()?.back.as_ref()?;
        (o.can == Can::Yes).then_some(&o.wait)
    }

    /// The host as the strip has it: the one this pane signed in to.
    pub(crate) fn host_name(&self) -> String {
        match &self.identity {
            Identity::Ssh(t) => t.host.clone(),
            i => i.default_title(),
        }
    }

    pub(super) fn bring_back(&mut self, open: bool, cx: &mut Context<Self>) {
        // What is typed on, or the second click of a double one, must not choose.
        let armed = (self.link_armed_at)
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(400));
        let Some(wait) = self.offered().cloned().filter(|_| armed) else {
            return;
        };
        if let Some(card) = self.link_card.take() {
            cx.emit(TerminalEvent::BringBack(Bring {
                uri: card.uri,
                wait,
                open,
            }));
        }
        cx.notify();
    }

    /// Title and sentence of the card. They claim nothing that only the link says (review M7).
    pub(super) fn offer_words(&self, wait: &Wait) -> (String, String) {
        let (host, port) = (self.host_name(), wait.port);
        match &wait.family {
            Family::Redirect { page } => (
                tr!(safety, "Bring this sign-in to {host}?", host = host),
                tr!(
                    safety,
                    "This link sends the sign-in to port {port} of the computer that runs the command. If you bring it to {host}, the command there holds the sign-in. Sign-in page: {page}",
                    port = port,
                    host = host,
                    page = page
                ),
            ),
            Family::Loopback => (
                tr!(safety, "Open this address through {host}?", host = host),
                tr!(
                    safety,
                    "This address is on {host} itself (port {port}), not on this computer.",
                    host = host,
                    port = port
                ),
            ),
        }
    }

    /// The choices of the card: Enter only opens, as on every link (review M6).
    pub(super) fn offer_rows(&self, wait: &Wait, cx: &mut Context<Self>) -> gpui::Div {
        let host = self.host_name();
        let bring = match &wait.family {
            Family::Redirect { .. } => {
                tr!(
                    safety,
                    "Open it and bring the sign-in to {host}",
                    host = host
                )
            }
            Family::Loopback => tr!(safety, "Open it through {host}", host = host),
        };
        let only = tr!(
            safety,
            "Only open the port: I open the link in another browser"
        );
        let rows = [
            ("link-bring", "B", bring, true),
            ("link-bring-only", "N", only.to_owned(), false),
        ];
        let rows = rows.into_iter().map(|(id, cap, name, open)| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(gpui::Role::Button)
                .aria_label(name.clone())
                .w_full()
                .min_h(px(28.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |v, _, _, cx| v.bring_back(open, cx)))
                .child(crate::workspace::keycap(cap))
                .child(div().flex_1().min_w_0().child(name))
        });
        div()
            .flex()
            .flex_col()
            // On a PROD host the card says so, as everything there does.
            .when(self.link.prod(), |d| {
                d.child(
                    div()
                        .flex()
                        .pb_1()
                        .child(crate::workspace::env_plate("prod", true)),
                )
            })
            .children(rows)
    }

    pub(crate) fn set_back_plate(&mut self, plate: Option<Plate>, cx: &mut Context<Self>) {
        self.back_plate = plate;
        cx.notify();
    }

    /// The server gave no answer: said on the plate while the port is open.
    pub(crate) fn back_refused(&mut self, why: String, cx: &mut Context<Self>) {
        if let Some(Plate::Open { refused, .. }) = &mut self.back_plate {
            *refused = Some(why);
            cx.notify();
        }
    }

    /// A key went to the terminal: what is over has been read.
    pub(super) fn back_read(&mut self) {
        if matches!(self.back_plate, Some(Plate::Said { .. })) {
            self.back_plate = None;
        }
    }

    pub(super) fn back_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = self.back_plate.as_ref()?;
        let (text, err, open) = match p {
            Plate::Open {
                port,
                host,
                until,
                refused,
            } => (
                tr!(
                    safety,
                    "Port {port} of this computer leads to {host} until {time}",
                    port = port,
                    host = host,
                    time = until
                ),
                refused.clone(),
                true,
            ),
            Plate::Said { text, err: true } => (String::new(), Some(text.clone()), false),
            Plate::Said { text, .. } => (text.clone(), None, false),
        };
        let stop = match open {
            true => tr!(button, ctx = "sign-in in the browser", "Stop"),
            false => tr!(button, ctx = "sign-in in the browser", "OK"),
        };
        Some(
            div()
                .absolute()
                .top(px(8.0))
                .left(px(12.0))
                .right(px(12.0))
                .flex()
                .justify_end()
                .child(
                    div()
                        .debug_selector(|| "back-plate".into())
                        .occlude()
                        .max_w(px(520.0))
                        .min_w_0()
                        .pl_2()
                        .pr_1()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .rounded(px(size::R_SM))
                        .shadow(theme::elevation(1))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .when(!text.is_empty(), |d| d.child(text))
                                .children(err.map(|e| div().text_color(c(color::ERROR)).child(e))),
                        )
                        .child(
                            div()
                                .id("back-stop")
                                .debug_selector(|| "back-stop".into())
                                .role(gpui::Role::Button)
                                .aria_label(stop)
                                .flex_none()
                                .px_2()
                                .py(px(2.0))
                                .rounded(px(size::R_SM))
                                .border_1()
                                .border_color(c(color::SEPARATOR_STRONG))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(color::HOVER)))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.back_read();
                                    if open {
                                        cx.emit(TerminalEvent::BackStop);
                                    }
                                    cx.notify();
                                }))
                                .child(stop),
                        ),
                ),
        )
    }

    /// Tests: a click on this address in the text.
    #[cfg(test)]
    pub(crate) fn link_for_test(&mut self, url: &str, cut: bool, cx: &mut Context<Self>) {
        self.plain_link(url.to_owned(), cut, cx);
    }

    /// Tests: a click on a link that the program marked with this address as its text.
    #[cfg(test)]
    pub(crate) fn marked_link_for_test(&mut self, url: &str, cx: &mut Context<Self>) {
        let action = LinkAction::Open;
        let back = self.offer(url, &action);
        self.marked_link(url.to_owned(), url.to_owned(), action, back, cx);
    }

    /// Tests: whether `url` gets an offer where a click would do `action`.
    #[cfg(test)]
    pub(crate) fn offers_for_test(&self, url: &str, action: &LinkAction) -> bool {
        self.offer(url, action).is_some()
    }

    /// Tests: what the card says the tab lacks.
    #[cfg(test)]
    pub(crate) fn lacks_for_test(&self) -> Option<String> {
        self.offer_lacks()
    }

    /// Tests: the address on the card.
    #[cfg(test)]
    pub(crate) fn card_uri_for_test(&self) -> Option<String> {
        self.link_card.as_ref().map(|c| c.uri.clone())
    }

    /// Tests: how many links the keyboard's list has.
    #[cfg(test)]
    pub(crate) fn screen_links_for_test(&self) -> usize {
        self.link_focus.as_ref().map_or(0, |(l, _)| l.len())
    }

    /// Tests: whether a press counts already.
    #[cfg(test)]
    pub(crate) fn link_fresh_for_test(&self) -> bool {
        (self.link_armed_at).is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(400))
    }

    /// Tests: a click on the web address under this cell.
    #[cfg(test)]
    pub(crate) fn click_cell_for_test(
        &mut self,
        col: u16,
        row: u16,
        cx: &mut Context<Self>,
    ) -> bool {
        self.plain_link_at(col, row, cx)
    }

    /// Tests: the card is older than the time in which nothing chooses.
    #[cfg(test)]
    pub(crate) fn link_read_for_test(&mut self) {
        let second = std::time::Duration::from_secs(1);
        self.link_armed_at = std::time::Instant::now().checked_sub(second);
    }

    /// Tests: whether the card offers it, and what the plate says.
    #[cfg(test)]
    pub(crate) fn back_for_test(&self) -> (bool, Option<&Plate>) {
        (self.offered().is_some(), self.back_plate.as_ref())
    }
}
