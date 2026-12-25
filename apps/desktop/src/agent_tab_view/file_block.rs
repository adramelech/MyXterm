//! The file block of the approval card and the viewer over it (design `MCP_SCRIPT_FILES.md` 8).

use super::*;
use crate::agents_desk::FileNote;
use crate::agents_file::{self as file, FileAct, Row};
use gpui::{AnyElement, ListAlignment, ListState, list};
use myxterm_agent_service::{CardFile, CheckedFile, FileCheck};

/// The check chord's key caps.
const FILE_KEYS: &[&str] = &[crate::platform::SECONDARY, "I"]; // l10n: not-ui key caps

/// The file as the host returned it, open over the card. Dropped with the card's render, and its bytes with the card.
#[derive(Clone)]
pub(super) struct Viewer {
    rows: Rc<Vec<Row>>,
    list: ListState,
}

impl Viewer {
    fn new(content: &[u8]) -> Viewer {
        let rows = file::rows(content);
        Viewer {
            // The end marker is a row too.
            list: ListState::new(rows.len() + 1, ListAlignment::Top, px(400.0)),
            rows: Rc::new(rows),
        }
    }
}

/// The host's path in the command block's style, cut in the middle when it is too long for `room`.
fn untrusted(path: &str, room: usize) -> gpui::Div {
    let (head, rest) = file::both_ends(path, room);
    let drawn = |t: &str| {
        file::path_segments(t)
            .iter()
            .flat_map(segment)
            .collect::<Vec<_>>()
    };
    let d = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_wrap()
        .font_family(theme::MONO_FONT)
        .children(drawn(head));
    match rest {
        None => d,
        Some((left_out, tail)) => d
            .child(
                div()
                    .px_1()
                    .font_family(theme::UI_FONT)
                    .text_color(c(color::WARN))
                    .child(trn!(
                        n = left_out,
                        one = "[{n} character not shown]",
                        other = "[{n} characters not shown]"
                    )),
            )
            .children(drawn(tail)),
    }
}

/// The line under a log block about its file.
pub(super) fn note(n: &FileNote) -> String {
    let clean = |p: &str| myxterm_agent_policy::text::sanitise_line(p, 400);
    match n {
        FileNote::Changed {
            path,
            window: false,
        } => tr!(
            safety,
            "Nothing ran: {path} differs from the file you checked.",
            path = clean(path)
        ),
        FileNote::Changed { path, window: true } => tr!(
            safety,
            "Nothing ran, and repeating ended: {path} changed.",
            path = clean(path)
        ),
        FileNote::NoWindow { path, why } => tr!(
            safety,
            "Repeating did not start. MyXterm could not read {path}: {why}",
            path = clean(path),
            why = file::why(*why)
        ),
    }
}

impl AgentTabView {
    /// The check chord, or a click on its button: check the file, or show it once it was checked.
    pub(super) fn file_act(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(card), Some(s)) = (self.tab.card(), self.shown.as_mut()) else {
            return;
        };
        match file::act(card) {
            // Signing in sends a saved password: as deliberate as Approve, and only on a card that is armed.
            Some(FileAct::Check) => {
                if s.state.approve_ready(self.hidden, Instant::now()).is_err() {
                    return;
                }
                s.state.refusal = self
                    .backend
                    .check_file(&s.request_id, s.render)
                    .err()
                    .map(|e| refusal_text(&e));
            }
            Some(FileAct::Show) => {
                self.viewer = file::checked(card).map(|c| Viewer::new(&c.file.bytes));
                self.backend.file_shown(&s.request_id);
                // The card counts as covered from now on, not from the next frame (code review R2 S2).
                self.hidden = Some(Hidden::Covered);
                if s.state.observe(false, Instant::now()) == Some(false) {
                    s.presented_at = None;
                    self.backend.card_hidden(&s.request_id);
                    self.arm_timer = None;
                }
                self.focus.focus(window, cx);
            }
            None => {}
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn file_act_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_act(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn approve_for_test(&mut self, cx: &mut Context<Self>) {
        self.decide(UserDecision::Approve { repeat: None }, false, cx);
    }

    pub(super) fn close_viewer(&mut self, cx: &mut Context<Self>) {
        self.viewer = None;
        cx.notify();
    }

    /// Keys while the viewer is open; `true` when the key was the viewer's.
    pub(super) fn viewer_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(v) = &self.viewer else {
            return false;
        };
        let page = v.list.viewport_bounds().size.height * 0.9;
        let line = px(size::TERMINAL_FONT * 1.5);
        match key {
            "escape" => self.viewer = None,
            "up" => v.list.scroll_by(-line),
            "down" => v.list.scroll_by(line),
            "pageup" => v.list.scroll_by(-page),
            "pagedown" | "space" => v.list.scroll_by(page),
            "home" => v.list.scroll_to(gpui::ListOffset::default()),
            "end" => v.list.scroll_to(gpui::ListOffset {
                item_ix: v.rows.len(),
                offset_in_item: px(0.0),
            }),
            _ => return false,
        }
        cx.notify();
        true
    }

    /// The file block: MyXterm's own facts about the file, and nothing of the agent's.
    pub(super) fn file_block(
        &self,
        card: &ApprovalCard,
        s: &Shown,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let drawn = self.drawn.clone();
        let base = div()
            .debug_selector(|| "agent-file".into())
            .relative()
            .flex_none()
            .w_full()
            .px_2()
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(size::R_SM))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .text_size(px(size::UI_SECONDARY));
        let (path, state, refused) = match &card.file {
            CardFile::NotDetected => return None,
            CardFile::Unclear => {
                return Some(
                    base.child(div().w_full().child(tr!(
                        safety,
                        "This command seems to run a file on the host, and MyXterm can't tell which one. It can't be checked, and the command can't be repeated without a card."
                    )))
                    .child(capture(drawn, |d| &d.file))
                    .into_any_element(),
                );
            }
            CardFile::File {
                path,
                state,
                refused,
            } => (path, state, refused),
        };
        let line = || div().w_full();
        let quiet = || line().text_color(c(color::TEXT_SECONDARY));
        let labelled = |label: &'static str, value: gpui::Div| {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(label),
                )
                .child(value)
        };
        let mut b = base.child(labelled(
            tr!(ctx = "agent card", "Runs the file"),
            untrusted(path, file::PATH_ON_CARD),
        ));
        // Once the human checked the file, the comparison says more.
        if let Some(t) = refused.filter(|_| !matches!(state, FileCheck::Checked(_))) {
            b = b.child(
                line()
                    .debug_selector(|| "agent-file-refused".into())
                    .text_color(c(color::WARN))
                    .child(tr!(
                        safety,
                        "MyXterm refused a run at {time}: the file had changed.",
                        time = file::at(t)
                    )),
            );
        }
        let again = |text: &'static str| (text, "agent-file-check");
        let mut button = None;
        match state {
            FileCheck::NotChecked => {
                b = b.child(quiet().child(file::before_check(card)));
                button = Some(again(tr!(button, ctx = "agent card", "Check the file")));
            }
            FileCheck::Checking => {
                b = b.child(
                    line()
                        .debug_selector(|| "agent-file-reading".into())
                        .child(tr!("Reading the file…")),
                );
            }
            FileCheck::Failed(why) => {
                b = b.child(line().text_color(c(color::WARN)).child(tr!(
                    safety,
                    "MyXterm could not read the file: {why} You can approve this one run; it can't be repeated without a card.",
                    why = file::why(*why)
                )));
                button = Some(again(tr!(button, ctx = "agent card", "Check the file")));
            }
            FileCheck::Checked(k) => {
                b = self.checked_facts(b, path, k);
                let odd = file::odd_bytes(&k.file.bytes);
                if odd > 0 {
                    b = b.child(
                        line()
                            .debug_selector(|| "agent-file-odd".into())
                            .text_color(c(color::WARN))
                            .child(trn!(
                                n = odd,
                                one = "{n} byte of it is not text. MyXterm shows it as a code.",
                                other =
                                    "{n} bytes of it are not text. MyXterm shows them as codes."
                            )),
                    );
                }
                button = Some((
                    tr!(button, ctx = "agent card", "Show the file"),
                    "agent-file-show",
                ));
            }
        }
        if let Some((label, id)) = button {
            // Checking waits for the arming delay like Approve; showing what was read doesn't.
            let ready = id == "agent-file-show"
                || s.state.approve_ready(self.hidden, Instant::now()).is_ok();
            b = b.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        disabled_unless(
                            Workspace::button_kind(id, "", label, ButtonKind::Secondary)
                                .debug_selector(move || id.into()),
                            ready,
                        )
                        .when(ready, |d| {
                            d.on_click(cx.listener(|v, ev: &ClickEvent, window, cx| {
                                if aimed(ev) {
                                    v.file_act(window, cx)
                                }
                            }))
                        }),
                    )
                    .child(
                        div()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(FILE_KEYS.join(" ")), // l10n: not-ui key caps
                    ),
            );
        }
        Some(b.child(capture(drawn, |d| &d.file)).into_any_element())
    }

    fn checked_facts(&self, mut b: gpui::Div, path: &str, k: &CheckedFile) -> gpui::Div {
        let quiet = || div().w_full().text_color(c(color::TEXT_SECONDARY));
        let f = &k.file;
        let path_row = |label: &'static str, path: &str, room| {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(label),
                )
                .child(untrusted(path, room))
        };
        if f.binding.real_path != path {
            b = b.child(path_row(
                tr!(ctx = "agent card", "Real path"),
                &f.binding.real_path,
                file::PATH_ON_CARD,
            ));
        }
        let mut facts = file::bytes(f.binding.size);
        if let Some(t) = f.modified.and_then(file::modified) {
            facts.push_str(" · ");
            facts.push_str(&tr!("modified {time} by the host's clock", time = t));
        }
        let compared = file::compared(k);
        b.child(quiet().child(facts))
            .child(
                quiet()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::CAPTION))
                    // l10n: not-ui hash name
                    .child(format!("SHA-256 {}", file::hash(&f.binding.sha256))),
            )
            .child(
                div()
                    .debug_selector(|| "agent-file-compared".into())
                    .w_full()
                    .when(compared.look, |d| d.text_color(c(color::WARN)))
                    .child(compared.text),
            )
            .children(compared.old_path.map(|p| {
                path_row(
                    tr!(ctx = "agent card", "Real path then"),
                    p,
                    file::OLD_PATH_ON_CARD,
                )
                .debug_selector(|| "agent-file-old-path".into())
            }))
            // The limits belong on the card, not in a tooltip (review M5).
            .child(quiet().child(tr!(
                safety,
                "The file can still change before or while it runs. Files it uses are not checked."
            )))
    }

    /// The viewer, over the whole tab: the card under it is not presented, so closing it starts the arming delay again.
    pub(super) fn viewer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = self.viewer.clone()?;
        let k = file::checked(self.tab.card()?)?;
        let rows = v.rows.clone();
        let count = file::line_count(&rows);
        let digits = count.to_string().len();
        let body = list(v.list.clone(), move |i, _, _| {
            let Some(r) = rows.get(i) else {
                return div()
                    .px_2()
                    .py_1()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(trn!(
                        n = count,
                        one = "End of the file: {n} line",
                        other = "End of the file: {n} lines"
                    ))
                    .into_any_element();
            };
            div()
                .w_full()
                .px_2()
                .flex()
                .gap_2()
                .font_family(theme::MONO_FONT)
                .text_size(px(size::TERMINAL_FONT))
                .child(
                    div()
                        .flex_none()
                        .w(px(8.0 * digits as f32 + 4.0))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(r.number.map_or_else(
                            || format!("{:>digits$}", "↳"),
                            |n| format!("{n:>digits$}"),
                        )),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .children(r.segs.iter().flat_map(segment)),
                    ),
                )
                .into_any_element()
        });
        Some(
            div()
                .debug_selector(|| "agent-file-viewer".into())
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .bg(c(color::TERMINAL))
                .child(
                    div()
                        .flex_none()
                        .p_2()
                        .flex()
                        .items_start()
                        .gap_2()
                        .bg(c(color::RAISED))
                        .border_b_1()
                        .border_color(c(color::SEPARATOR))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(tr!(
                                    safety,
                                    "The file as the host returned it at {time}. MyXterm does not judge it.",
                                    time = file::at(k.at)
                                )))
                                .child(
                                    untrusted(&k.file.binding.real_path, file::PATH_IN_VIEWER)
                                        .text_size(px(size::UI_SECONDARY)),
                                ),
                        )
                        .child(
                            Workspace::button_kind(
                                "agent-file-close",
                                "",
                                tr!(button, ctx = "card button", "Close"),
                                ButtonKind::Secondary,
                            )
                            .debug_selector(|| "agent-file-close".into())
                            .on_click(cx.listener(|v, _, _, cx| v.close_viewer(cx))),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "agent-file-rows".into())
                        .flex_1()
                        .min_h_0()
                        .py_1()
                        .child(body.size_full()),
                )
                .into_any_element(),
        )
    }
}
