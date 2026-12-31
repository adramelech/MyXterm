//! How a database tab looks, and its keys.

use super::query::SHOWN_LINES;
use super::*;
use crate::rdp_view::{RdpView, checkbox};
use crate::remote_view::chrome::{card_frame, note};
use crate::select_text::{list_text, page_text};
use myxterm_db::tree::Relation;
use std::ops::Range;

const PAGE: &str = "database";
const STRIP: &str = "database-strip";
const VALUE: &str = "database-value";
const ROW_H: f32 = 24.0;
const TREE_W: f32 = 240.0;
/// The column with the rows' numbers.
const NUMBER_W: f32 = 56.0;
/// One character of the grid's font, about, and a cell's room at both sides.
const CHAR_W: f32 = 7.8;
const CELL_ROOM: f32 = 17.0;
const MIN_W: f32 = 48.0;
const MAX_W: f32 = 420.0;
/// Rows that say how wide a column is.
const MEASURED: usize = 200;
/// The most of a value that is drawn in a cell and below the grid.
const IN_CELL: usize = 200;
const BELOW: usize = 8 * 1024;

pub(super) fn widths(columns: &[Column], rows: &[Row]) -> Vec<f32> {
    let of = |s: &str| s.chars().take(80).count() as f32 * CHAR_W + CELL_ROOM;
    let mut w: Vec<f32> = columns.iter().map(|c| of(&c.name).max(MIN_W)).collect();
    for r in rows.iter().take(MEASURED) {
        for (w, c) in w.iter_mut().zip(r.iter()) {
            *w = w.max(c.as_ref().map_or(MIN_W, |c| of(&c.text)));
        }
    }
    w.iter().map(|w| w.min(MAX_W).ceil()).collect()
}

/// The columns that are in sight at `x`, and how much of the first is cut off at the left.
fn in_sight(widths: &[f32], x: f32, room: f32) -> (Range<usize>, f32) {
    let (mut left, mut from) = (0.0, 0);
    while from + 1 < widths.len() && left + widths[from] <= x {
        left += widths[from];
        from += 1;
    }
    let (mut to, mut right) = (from, left);
    while to < widths.len() && right < x + room {
        right += widths[to];
        to += 1;
    }
    (from..to, (x - left).max(0.0))
}

pub(super) fn kind_words(kind: Relation, rows: Option<u64>) -> String {
    let kind = match kind {
        Relation::Table => tr!(ctx = "database tree", "table"),
        Relation::Partitioned => tr!(ctx = "database tree", "partitioned table"),
        Relation::View => tr!(ctx = "database tree", "view"),
        Relation::Materialized => tr!(ctx = "database tree", "materialized view"),
        Relation::Foreign => tr!(ctx = "database tree", "foreign table"),
    };
    match rows {
        Some(n) => trn!(
            n = n,
            one = "{kind}, about {n} row",
            other = "{kind}, about {n} rows",
            kind = kind
        ),
        None => kind.into(),
    }
}

fn caption(text: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(size::CAPTION))
        .text_color(c(color::TEXT_SECONDARY))
        .child(page_text(PAGE, text))
}

impl DbView {
    // ---------------------------------------------------------------- keys

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let ready = matches!(self.stage, Stage::Ready | Stage::Ended);
        let used = match key {
            "enter" if m.secondary(cx) && ready => {
                let now = cx.background_executor().now();
                if self.guard.key_down(now, ev.is_held) && !(self.is_prod(cx) && self.just_up(cx)) {
                    self.run(false, cx);
                }
                true
            }
            "enter" if !m.modified() && matches!(self.stage, Stage::Form) => {
                // In a field of the form; a button or a tick has its own.
                let fields = [
                    &self.form.host,
                    &self.form.port,
                    &self.form.database,
                    &self.form.user,
                ];
                let typed = (fields.iter()).any(|f| f.focus_handle(cx).is_focused(window))
                    || self.form.password.focus_handle(cx).is_focused(window);
                if typed && !ev.is_held {
                    self.connect(cx);
                }
                typed
            }
            "escape" if self.running.is_some() && !ev.is_held => {
                self.cancel(cx);
                true
            }
            _ if self.tree_focus.is_focused(window) => self.tree_key(key, m.modified(), cx),
            _ if self.grid_focus.is_focused(window) => self.grid_key(key, m, cx),
            "enter" if self.find.focus_handle(cx).is_focused(window) => {
                self.reload_tree(cx);
                true
            }
            _ if ready => self.query_key(ev, window, cx),
            _ => false,
        };
        if used {
            cx.stop_propagation();
        }
    }

    fn key_up(&mut self, ev: &KeyUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if ev.keystroke.key == "enter" {
            self.guard.key_up();
        }
    }

    fn tree_key(&mut self, key: &str, modified: bool, cx: &mut Context<Self>) -> bool {
        let n = self.tree.lines.len();
        if n == 0 || modified {
            return false;
        }
        let at = self.tree.at;
        let node = self.tree.lines.get(at).and_then(|l| l.node.clone());
        let open = node.as_ref().is_some_and(|n| self.tree.open.contains(n));
        let to = match key {
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(n - 1),
            "home" => 0,
            "end" => n - 1,
            "pageup" => at.saturating_sub(20),
            "pagedown" => (at + 20).min(n - 1),
            "right" => {
                match node {
                    Some(node) if !open => self.toggle(node, cx),
                    Some(_) => self.tree.at = (at + 1).min(n - 1),
                    None => {}
                }
                cx.notify();
                return true;
            }
            "left" => {
                match node {
                    Some(node) if open => self.toggle(node, cx),
                    // To the name it is under.
                    _ => {
                        let deep = self.tree.lines[at].deep;
                        let up = (self.tree.lines[..at].iter()).rposition(|l| l.deep < deep);
                        self.tree.at = up.unwrap_or(at);
                    }
                }
                cx.notify();
                return true;
            }
            "enter" => {
                self.enter_twig(at, cx);
                return true;
            }
            _ => return false,
        };
        self.tree.at = to;
        self.tree_scroll
            .scroll_to_item(to, gpui::ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    /// Enter or a double click: a table's statement goes into the field, a schema opens.
    fn enter_twig(&mut self, at: usize, cx: &mut Context<Self>) {
        match self.tree.lines.get(at).and_then(|l| l.node.clone()) {
            Some(Node::Relation(s, r)) => self.look(&s, &r, cx),
            Some(n) => self.toggle(n, cx),
            None => {}
        }
    }

    fn grid_key(&mut self, key: &str, m: &gpui::Modifiers, cx: &mut Context<Self>) -> bool {
        let room = self.grid_room();
        let Some(t) = &mut self.table else {
            return false;
        };
        if key == "c" && m.secondary(cx) {
            let text = (t.rows.get(t.at.0)).and_then(|r| r.get(t.at.1)?.as_ref());
            if let Some(cell) = text {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(cell.text.to_string()));
            }
            return true;
        }
        if m.modified() || t.rows.is_empty() || t.columns.is_empty() {
            return false;
        }
        let (rows, columns) = (t.rows.len() - 1, t.columns.len() - 1);
        let (r, col) = t.at;
        t.at = match key {
            "up" => (r.saturating_sub(1), col),
            "down" => ((r + 1).min(rows), col),
            "pageup" => (r.saturating_sub(20), col),
            "pagedown" => ((r + 20).min(rows), col),
            "left" => (r, col.saturating_sub(1)),
            "right" => (r, (col + 1).min(columns)),
            "home" => (r, 0),
            "end" => (r, columns),
            _ => return false,
        };
        let left: f32 = t.widths[..t.at.1].iter().sum();
        let right = left + t.widths[t.at.1];
        t.x = t.x.max(right - room).min(left).max(0.0);
        self.grid_scroll
            .scroll_to_item(t.at.0, gpui::ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    /// The width that columns have.
    fn grid_room(&self) -> f32 {
        let w = f32::from(self.grid_scroll.0.borrow().base_handle.bounds().size.width);
        (w - NUMBER_W).max(MIN_W)
    }

    fn wheel(&mut self, ev: &gpui::ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let d = ev.delta.pixel_delta(px(ROW_H));
        let (x, y) = (f32::from(d.x), f32::from(d.y));
        let by = if ev.modifiers.shift && x == 0.0 { y } else { x };
        let sideways = ev.modifiers.shift || x.abs() > y.abs();
        let room = self.grid_room();
        let Some(t) = self.table.as_mut().filter(|_| sideways && by != 0.0) else {
            return;
        };
        let most = (t.widths.iter().sum::<f32>() - room).max(0.0);
        let to = (t.x - by).clamp(0.0, most);
        cx.stop_propagation();
        if to != t.x {
            t.x = to;
            cx.notify();
        }
    }

    // ---------------------------------------------------------------- the strip

    /// Which server this is, by its own word, and how. It is part of every state after the sign-in.
    fn strip(&self, cx: &App) -> gpui::AnyElement {
        let env = self.environment(cx);
        let prod = self.is_prod(cx);
        let plates = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(match &env {
                Some(e) => env_plate(e, true),
                None => plate(
                    tr!(safety, "ENVIRONMENT NOT SET").into(),
                    color::TEXT_TERTIARY,
                    false,
                ),
            });
        let (Some(w), Some(g)) = (&self.welcome, &self.goal) else {
            return plates
                .child(page_text(
                    STRIP,
                    tr!("PostgreSQL through {host}", host = self.via),
                ))
                .into_any_element();
        };
        let id = &w.identity;
        let mut who = shown(&id.user);
        if id.login != id.user {
            who = tr!(
                "{user} (signed in as {login})",
                user = who,
                login = shown(&id.login)
            );
        }
        let name = tr!(
            safety,
            "{user} \u{b7} {database} @ {address} via {host}",
            user = who,
            database = shown(&id.database),
            address = g.address(),
            host = self.via
        );
        let admin = !w.powers.is_empty();
        let what = match admin {
            true => tr!(safety, "READ-ONLY GUARD \u{b7} ADMIN ACCOUNT"),
            false => tr!(safety, "READ ONLY"),
        };
        let ended = matches!(self.stage, Stage::Ended);
        plates
            .flex_wrap()
            .w_full()
            .min_h(px(size::IDENTITY_STRIP))
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .when(prod, |d| d.border_t_2().border_color(c(color::PROD)))
            .bg(c(color::APP))
            .id("db-strip")
            .debug_selector(|| "db-strip".into())
            .role(gpui::Role::Group)
            .aria_label(format!("{name} \u{b7} {what}")) // l10n: not-ui put together from translated parts
            .child(
                div()
                    .min_w_0()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(color::TEXT))
                    .child(page_text(STRIP, name)),
            )
            .child(plate(
                what.into(),
                if admin { color::WARN } else { color::OK },
                false,
            ))
            .when(id.replica || self.replica, |d| {
                d.child(plate(
                    tr!(ctx = "database server", "REPLICA").into(),
                    color::TEXT_TERTIARY,
                    false,
                ))
            })
            .when(ended, |d| {
                d.child(plate(
                    tr!(ctx = "database tab", "NOT CONNECTED").into(),
                    color::ERROR,
                    false,
                ))
            })
            .child(plate(
                tr!(ctx = "unfinished feature", "PREVIEW").into(),
                color::TEXT_TERTIARY,
                false,
            ))
            .child(caption(tr!(
                "PostgreSQL {version}",
                version = shown(&w.version)
            )))
            .into_any_element()
    }

    /// What there is to say about this connection, below the strip.
    fn about(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        if let Some((bad, how)) = self.sign_in_words() {
            v.push((bad, how.to_owned()));
        }
        let powers = self.welcome.as_ref().map_or(&[][..], |w| &w.powers);
        if !powers.is_empty() {
            let names: Vec<String> = powers.iter().take(8).map(|p| shown(p)).collect();
            v.push((
                true,
                tr!(
                    safety,
                    "This account may do more than read tables, and reading alone can use it: write files, start programs or stop other sessions on the server ({powers}). For real protection use an account that may only read.",
                    powers = names.join(", ")
                ),
            ));
        }
        if self.other_format {
            v.push((
                true,
                tr!("A statement changed how the server writes values: dates and numbers of that result may look different.").into(),
            ));
        }
        v
    }

    #[cfg(test)]
    pub(super) fn about_for_test(&self) -> Vec<String> {
        self.about().into_iter().map(|(_, t)| t).collect()
    }

    // ---------------------------------------------------------------- the form

    fn form(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = |name: &'static str, field: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(110.0))
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(name),
                )
                .child(div().flex_1().min_w_0().child(field))
        };
        let tls = self.wants_tls(cx);
        let host = self.host_typed(cx);
        let near = self.place(&host, 1).is_on_the_host();
        let session_prod = {
            let ws = self.ws.upgrade();
            let e = ws.and_then(|w| w.read(cx).session_env(self.session.as_deref()));
            let e = most_severe_env([e, self.env.clone()].into_iter());
            e.as_deref().is_some_and(myxterm_sessions::is_prod_env)
        };
        let f = &self.form;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(page_text(PAGE, tr!("Database"))),
            )
            .child(self.strip(cx))
            .child(caption(tr!(
                "Reads a PostgreSQL database that this SSH host can reach. The connection goes through the terminal's own SSH connection; no port is opened on this computer. This is a preview: it only reads."
            )))
            .children(self.said_line())
            .child(row(tr!(ctx = "database form", "Host"), f.host.clone().into_any_element()))
            .child(row(tr!(ctx = "database form", "Port"), f.port.clone().into_any_element()))
            .child(row(tr!(ctx = "database form", "Account"), f.user.clone().into_any_element()))
            .child(row(tr!(ctx = "database form", "Password"), f.password.clone().into_any_element()))
            .child(row(tr!(ctx = "database form", "Database"), f.database.clone().into_any_element()))
            .child(checkbox(
                "db-tls",
                &f.tls_box,
                tls,
                tr!(safety, "Encrypt from the SSH host to the database (TLS) and check its certificate").into(),
                |v: &mut Self, cx| {
                    let now = v.wants_tls(cx);
                    v.form.tls = Some(!now);
                },
                cx,
            ))
            .when(!tls && !near && !host.is_empty(), |d| {
                d.child(note(
                    tr!(safety, "SSH protects the way to {host}. From there to the database nothing is encrypted.", host = self.via),
                    color::WARN,
                ))
            })
            .when(!session_prod, |d| {
                d.child(checkbox(
                    "db-prod",
                    &f.prod_box,
                    f.prod,
                    tr!(safety, "This is a production database").into(),
                    |v: &mut Self, _| v.form.prod = !v.form.prod,
                    cx,
                ))
            })
            .child(caption(tr!(
                "The password isn't saved. Files such as .pgpass aren't read."
            )))
            .child(
                div().flex().child(
                    Workspace::button("db-connect", "", tr!(button, ctx = "card button", "Connect"), true)
                        .debug_selector(|| "db-connect".into())
                        .on_click(cx.listener(|v, _, _, cx| v.connect(cx))),
                ),
            )
            .into_any_element()
    }

    fn certificate_card(&self, info: &CertInfo, armed: bool, cx: &mut Context<Self>) -> gpui::Div {
        let prod = self.is_prod(cx);
        let address = self.goal.as_ref().map(Goal::address).unwrap_or_default();
        let trust = match (prod, armed) {
            (true, true) => tr!(safety, "Press again: trust it for this PROD database"),
            _ => tr!(safety, "Trust it for this database"),
        };
        card_frame(
            prod,
            tr!(safety, ctx = "card title", "Unknown certificate").into(),
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(note(
                    tr!(
                        safety,
                        "This computer doesn't trust the certificate that {address} presented. No password was sent.",
                        address = address
                    ),
                    color::WARN,
                ))
                .child(RdpView::cert_lines(info))
                .child(note(
                    tr!("Many database servers have a certificate they made themselves. Compare the SHA-256 value with the one your administrator gives you. It will be trusted only for this address through this SSH host."),
                    color::TEXT_SECONDARY,
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Workspace::button("db-cert-back", "", tr!(button, "Back"), false)
                                .debug_selector(|| "db-cert-back".into())
                                .on_click(cx.listener(|v, _, _, cx| v.back_to_form(None, cx))),
                        )
                        .child(
                            Workspace::button_kind(
                                "db-cert-trust",
                                "",
                                trust,
                                if prod { ButtonKind::Danger } else { ButtonKind::Secondary },
                            )
                            .debug_selector(|| "db-cert-trust".into())
                            .on_click(cx.listener(|v, _, _, cx| v.trust(cx))),
                        ),
                ),
        )
    }

    fn said_line(&self) -> Option<gpui::AnyElement> {
        let (bad, text) = self.said.as_ref()?;
        let col = if *bad {
            color::WARN
        } else {
            color::TEXT_SECONDARY
        };
        Some(
            div()
                .id("db-said")
                .debug_selector(|| "db-said".into())
                .role(gpui::Role::Status)
                .aria_label(text.clone())
                .max_h(px(140.0))
                .overflow_y_scroll()
                .text_color(c(col))
                .child(page_text(PAGE, text.clone()))
                .into_any_element(),
        )
    }

    // ---------------------------------------------------------------- the tree

    fn twig(&self, i: usize, on: bool, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let l = self.tree.lines.get(i)?;
        let open = l.node.as_ref().map(|n| self.tree.open.contains(n));
        let tints = theme::tints();
        let col = match l.says {
            Some(true) => color::WARN,
            Some(false) => color::TEXT_SECONDARY,
            None => color::TEXT,
        };
        let whole = match l.more.is_empty() {
            true => l.name.clone(),
            false => format!("{} \u{b7} {}", l.name, l.more),
        };
        Some(
            div()
                .id(("db-twig", i))
                .debug_selector(move || format!("db-twig-{i}"))
                .role(gpui::Role::ListItem)
                .aria_label(whole.clone())
                .aria_selected(on)
                .aria_level(l.deep + 1)
                .when_some(open, |d, o| d.aria_expanded(o))
                .w_full()
                .h(px(ROW_H))
                .pl(px(6.0 + 14.0 * l.deep as f32))
                .pr(px(crate::page_scroll::ROOM))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(size::R_SM))
                .when(on && tints, |d| d.bg(c(color::SELECTED)))
                .when(on && !tints, |d| {
                    d.border_2().border_color(c(color::ACCENT))
                })
                .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                .tooltip(crate::files_panel::tip(whole, &[]))
                .when_some(open, |d, o| {
                    let icon_name = if o { "chevron-down" } else { "chevron-right" };
                    d.child(
                        div()
                            .id(("db-twig-open", i))
                            .debug_selector(move || format!("db-twig-open-{i}"))
                            .flex_none()
                            .cursor_pointer()
                            .child(icon(icon_name, 14.0, color::TEXT_TERTIARY))
                            .on_click(cx.listener(move |v, _, window, cx| {
                                cx.stop_propagation();
                                v.tree.at = i;
                                window.focus(&v.tree_focus, cx);
                                if let Some(n) = v.tree.lines.get(i).and_then(|l| l.node.clone()) {
                                    v.toggle(n, cx);
                                }
                            })),
                    )
                })
                .when(!l.icon.is_empty(), |d| {
                    d.child(icon(l.icon, 14.0, color::TEXT_TERTIARY))
                })
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(1.0)
                        .truncate()
                        .text_color(c(col))
                        .child(l.name.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(l.more.clone()),
                )
                .on_click(cx.listener(move |v, ev: &gpui::ClickEvent, window, cx| {
                    v.tree.at = i;
                    window.focus(&v.tree_focus, cx);
                    if ev.click_count() > 1 {
                        v.enter_twig(i, cx);
                    }
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn tree(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let list = gpui::uniform_list(
            "db-tree-rows",
            self.tree.lines.len(),
            cx.processor(|v, range: Range<usize>, window, cx| {
                let here = v.tree_focus.is_focused(window);
                (range.filter_map(|i| v.twig(i, here && i == v.tree.at, cx))).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.tree_scroll)
        .size_full();
        div()
            .w(px(TREE_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_r_1()
            .border_color(c(color::SEPARATOR))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.find.clone()))
                    .child(
                        focusable_flat(div().id("db-refresh"))
                            .debug_selector(|| "db-refresh".into())
                            .role(gpui::Role::Button)
                            .aria_label(tr!("Read the tables again"))
                            .p(px(5.0))
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .tooltip(crate::files_panel::tip(tr!("Read the tables again"), &[]))
                            .child(icon("refresh", 14.0, color::TEXT_SECONDARY))
                            .on_click(cx.listener(|v, _, _, cx| v.reload_tree(cx))),
                    ),
            )
            .child(
                focusable_flat(div().id("db-tree"))
                    .track_focus(&self.tree_focus)
                    .debug_selector(|| "db-tree".into())
                    .role(gpui::Role::List)
                    .aria_label(tr!("Tables of this database"))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(crate::page_scroll::tracked_rows(
                        "db-tree-bar",
                        div().size_full(),
                        &self.tree_scroll,
                        list,
                    )),
            )
            .into_any_element()
    }

    // ---------------------------------------------------------------- the statement

    fn statement(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let live = matches!(self.stage, Stage::Ready);
        let rows = self.lines.iter().enumerate().map(|(i, l)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(28.0))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child((i + 1).to_string()),
                )
                .child(
                    div()
                        .id(("db-line", i))
                        .debug_selector(move || format!("db-line-{i}"))
                        .flex_1()
                        .min_w_0()
                        .child(l.clone()),
                )
        });
        let buttons = div().flex().flex_wrap().items_center().gap_2();
        let buttons = match &self.running {
            Some(r) => buttons
                .child(
                    Workspace::button("db-stop", "", tr!(button, ctx = "database", "Stop"), false)
                        .debug_selector(|| "db-stop".into())
                        .when(r.stop.is_some(), |d| d.opacity(0.45))
                        .on_click(cx.listener(|v, _, _, cx| v.cancel(cx))),
                )
                .child(caption(match r.stop {
                    None => tr!("Running\u{2026}"),
                    Some(None) => tr!("Asking the server to stop\u{2026}"),
                    Some(Some(true)) => tr!("The server was asked to stop. Waiting for its answer\u{2026}"),
                    Some(Some(false)) => tr!("The server couldn't be asked to stop. The statement ends at its time limit."),
                })),
            None => buttons
                .child(
                    Workspace::button("db-run", "", tr!(button, ctx = "database", "Run"), true)
                        .debug_selector(|| "db-run".into())
                        .when(!live, |d| d.opacity(0.45))
                        .on_click(cx.listener(|v, _, _, cx| v.run(false, cx))),
                )
                .child(
                    Workspace::button("db-plan", "", tr!(button, "Show plan"), false)
                        .debug_selector(|| "db-plan".into())
                        .when(!live, |d| d.opacity(0.45))
                        .on_click(cx.listener(|v, _, _, cx| v.run(true, cx))),
                )
                .child(caption(tr!(
                    "{run}: run   \u{b7}   {back}: earlier statements of this tab",
                    run = crate::platform::key("⌘Enter", "Ctrl+Enter"),
                    back = crate::platform::key("⌥↑", "Alt+↑")
                ))),
        };
        let last = match live {
            true => Workspace::button_kind(
                "db-disconnect",
                "",
                tr!(button, ctx = "database", "Disconnect"),
                ButtonKind::Ghost,
            )
            .on_click(cx.listener(|v, _, _, cx| v.disconnect(cx))),
            false => Workspace::button("db-again", "", tr!(button, "Connect again\u{2026}"), true)
                .on_click(cx.listener(|v, _, _, cx| {
                    // The tables and results stay until another database is connected.
                    v.said = None;
                    v.stage = Stage::Form;
                    v.refocus = true;
                    cx.notify();
                })),
        };
        let last = last.debug_selector(|| "db-end".into());
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .child(
                div()
                    .id("db-query")
                    .debug_selector(|| "db-query".into())
                    .capture_action(cx.listener(Self::on_paste))
                    .capture_action(cx.listener(Self::on_backspace))
                    .track_scroll(&self.query_scroll)
                    .overflow_y_scroll()
                    .max_h(px(SHOWN_LINES as f32 * 32.0))
                    .p(px(2.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(buttons))
                    .child(last),
            )
            .into_any_element()
    }

    // ---------------------------------------------------------------- the grid

    fn grid_row(&self, r: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let t = self.table.as_ref()?;
        let row = t.rows.get(r)?;
        let (columns, cut) = in_sight(&t.widths, t.x, self.grid_room());
        let tints = theme::tints();
        let cells = columns.map(|i| {
            let on = t.at == (r, i);
            let value = row.get(i).and_then(|c| c.as_ref());
            let (text, col) = match value {
                None => ("NULL".to_owned(), color::TEXT_TERTIARY), // l10n: not-ui SQL
                Some(v) => {
                    let mut s = myxterm_db::text::shown_up_to(&v.text, IN_CELL);
                    if v.is_cut() && v.text.len() <= IN_CELL {
                        s.push('\u{2026}');
                    }
                    (s, color::TEXT)
                }
            };
            let label = match value {
                None => tr!(
                    "{column}: no value (NULL)",
                    column = shown(&t.columns[i].name)
                ),
                Some(_) => format!("{}: {text}", shown(&t.columns[i].name)), // l10n: not-ui data
            };
            div()
                .id(("db-cell", r * myxterm_db::wire::COLUMNS + i))
                .debug_selector(move || format!("db-cell-{r}-{i}"))
                .aria_label(label)
                .aria_selected(on)
                .flex_none()
                .w(px(t.widths[i]))
                .h_full()
                .px(px(8.0))
                .flex()
                .items_center()
                .border_r_1()
                .border_color(c(color::SEPARATOR))
                .when(value.is_some() && t.columns[i].is_number(), |d| {
                    d.justify_end()
                })
                .when(on && tints, |d| d.bg(c(color::SELECTED)))
                .when(on && !tints, |d| {
                    d.border_2().border_color(c(color::ACCENT))
                })
                .text_color(c(col))
                .when(value.is_none(), |d| d.italic())
                .child(div().min_w_0().truncate().child(text))
                .on_click(cx.listener(move |v, _, window, cx| {
                    if let Some(t) = &mut v.table {
                        t.at = (r, i);
                    }
                    window.focus(&v.grid_focus, cx);
                    cx.notify();
                }))
        });
        Some(
            div()
                .w_full()
                .h(px(ROW_H))
                .flex()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .child(
                    div()
                        .w(px(NUMBER_W))
                        .flex_none()
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .justify_end()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child((r + 1).to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(div().h_full().flex().ml(px(-cut)).children(cells)),
                )
                .into_any_element(),
        )
    }

    fn grid(&self, t: &Table, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (columns, cut) = in_sight(&t.widths, t.x, self.grid_room());
        let (first, last) = (columns.start + 1, columns.end);
        let head = columns.map(|i| {
            let col = &t.columns[i];
            let name = shown(&col.name);
            let tip = match col.type_name() {
                Some(k) => format!("{name} \u{b7} {k}"),
                None => name.clone(),
            };
            div()
                .id(("db-column", i))
                .debug_selector(move || format!("db-column-{i}"))
                .flex_none()
                .w(px(t.widths[i]))
                .h_full()
                .px(px(8.0))
                .flex()
                .items_center()
                .border_r_1()
                .border_color(c(color::SEPARATOR))
                .when(col.is_number(), |d| d.justify_end())
                .tooltip(crate::files_panel::tip(tip, &[]))
                .child(div().min_w_0().truncate().child(name))
        });
        let list = gpui::uniform_list(
            "db-rows",
            t.rows.len(),
            cx.processor(|v, range: Range<usize>, _, cx| {
                range.filter_map(|r| v.grid_row(r, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.grid_scroll)
        .size_full();
        let n = t.rows.len();
        let mut end = trn!(ctx = "database", n = n, one = "{n} row", other = "{n} rows");
        let more = t.end == End::More && !t.closed;
        end += &match (&t.end, t.closed) {
            (End::All(_), _) => String::new(),
            (End::Limit, _) => format!(
                " \u{b7} {}",
                tr!("only the first ones: a result ends at 100 000 rows or 64 MB")
            ),
            (End::More, false) => format!(" \u{b7} {}", tr!("there may be more")),
            (End::More, true) => format!(
                " \u{b7} {}",
                tr!("there may be more: the open result was closed, run the statement again")
            ),
        };
        if last - first + 1 < t.columns.len() {
            end += &format!(
                " \u{b7} {}",
                tr!(
                    "columns {first} to {last} of {all}",
                    first = first,
                    last = last,
                    all = t.columns.len()
                )
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            // Above the rows: notices come up in the corner below, over whatever is there.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .border_b_1()
                    .border_color(c(color::SEPARATOR))
                    .child(
                        div()
                            .debug_selector(|| "db-count".into())
                            .flex_1()
                            .min_w(px(160.0))
                            .child(caption(end)),
                    )
                    .when(more, |d| {
                        d.child(
                            Workspace::button("db-more", "", tr!("Next 1000 rows"), false)
                                .debug_selector(|| "db-more".into())
                                .when(self.running.is_some(), |d| d.opacity(0.45))
                                .on_click(cx.listener(|v, _, _, cx| v.more(cx))),
                        )
                    })
                    .when(n > 0, |d| {
                        d.child(checkbox(
                            "db-stored",
                            &self.stored_box,
                            self.stored,
                            tr!("Exactly as stored").into(),
                            |v: &mut Self, _| v.stored = !v.stored,
                            cx,
                        ))
                        .child(
                            Workspace::button("db-copy", "", tr!(button, "Copy rows"), false)
                                .debug_selector(|| "db-copy".into())
                                .on_click(cx.listener(|v, _, _, cx| v.copy_rows(cx))),
                        )
                        .child(
                            Workspace::button("db-csv", "", tr!("Save as CSV\u{2026}"), false)
                                .debug_selector(|| "db-csv".into())
                                .on_click(cx.listener(|v, _, _, cx| v.save_rows(cx))),
                        )
                    }),
            )
            .when(n > 0 && !self.stored, |d| {
                d.child(div().px_2().pb_2().child(caption(tr!(
                    "Text that a spreadsheet would run as a formula gets an apostrophe in front."
                ))))
            })
            .child(
                focusable_flat(div().id("db-grid"))
                    .track_focus(&self.grid_focus)
                    .debug_selector(|| "db-grid".into())
                    .role(gpui::Role::Group)
                    .aria_label(tr!("Result"))
                    .on_scroll(cx.listener(Self::wheel))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::UI_SECONDARY))
                    .child(
                        div()
                            .flex_none()
                            .h(px(ROW_H + 2.0))
                            .flex()
                            .bg(c(color::SURFACE))
                            .border_b_1()
                            .border_color(c(color::BORDER))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(div().w(px(NUMBER_W)).flex_none())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(div().h_full().flex().ml(px(-cut)).children(head)),
                            ),
                    )
                    .child(crate::page_scroll::tracked_rows(
                        "db-grid-bar",
                        div().flex_1().min_h_0(),
                        &self.grid_scroll,
                        list,
                    )),
            )
            .children(self.value(t))
            .into_any_element()
    }

    /// The whole value of the marked cell.
    fn value(&self, t: &Table) -> Option<gpui::AnyElement> {
        let (r, i) = t.at;
        let (cell, col) = (t.rows.get(r)?.get(i)?, t.columns.get(i)?);
        let mut head = shown(&col.name);
        if let Some(k) = col.type_name() {
            head += &format!(" \u{b7} {k}");
        }
        let text = match cell {
            None => tr!("No value (NULL)").to_owned(),
            Some(v) if v.text.is_empty() => tr!("Empty text").to_owned(),
            Some(v) => {
                let here = v.text.len().min(BELOW);
                if (v.whole as usize) > here && !v.odd {
                    head += " \u{b7} ";
                    head += &tr!("the first {n} of {all} bytes", n = here, all = v.whole);
                }
                if v.odd {
                    head += " \u{b7} ";
                    head += tr!("some bytes aren't valid text and were replaced");
                }
                // Its lines stay lines.
                (v.text.split('\n').take(200))
                    .scan(0, |n, l| {
                        let room = BELOW.saturating_sub(*n);
                        *n += l.len() + 1;
                        (room > 0).then(|| myxterm_db::text::shown_up_to(l, room))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        };
        let quiet = cell.as_ref().is_none_or(|v| v.text.is_empty());
        Some(
            div()
                .flex_none()
                .max_h(px(110.0))
                .id("db-value")
                .debug_selector(|| "db-value".into())
                .overflow_y_scroll()
                .p_2()
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .child(caption(head))
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(if quiet {
                            color::TEXT_TERTIARY
                        } else {
                            color::TEXT
                        }))
                        .child(page_text(VALUE, text)),
                )
                .into_any_element(),
        )
    }

    fn work(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let about = self.about();
        let notes = (about.into_iter().enumerate()).map(|(i, (bad, text))| {
            div()
                .text_size(px(size::CAPTION))
                .text_color(c(if bad {
                    color::WARN
                } else {
                    color::TEXT_SECONDARY
                }))
                .child(list_text(STRIP, i, text))
        });
        let said = self.said_line();
        let notices = (!self.notices.is_empty()).then(|| {
            div()
                .id("db-notices")
                .debug_selector(|| "db-notices".into())
                .max_h(px(80.0))
                .overflow_y_scroll()
                .children((self.notices.iter().enumerate()).map(|(i, n)| {
                    div()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(list_text(PAGE, i, n.clone()))
                }))
        });
        let result = match &self.table {
            Some(t) if t.columns.is_empty() => None,
            Some(t) => Some(self.grid(t, cx)),
            None => None,
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.strip(cx))
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .flex()
                    .flex_col()
                    .children(notes),
            )
            .child(
                div().flex_1().min_h_0().flex().child(self.tree(cx)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(self.statement(cx))
                        .child(
                            div()
                                .flex_none()
                                .px_2()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(said)
                                .children(notices),
                        )
                        .children(result),
                ),
            )
            .into_any_element()
    }
}

impl Render for DbView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Only when the keyboard was here: nothing that comes from outside takes it from another place.
        if std::mem::take(&mut self.refocus) && self.focus.contains_focused(window, cx) {
            window.focus(&self.focus_handle(cx), cx);
        }
        let frame = div()
            .id("database")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .size_full()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT));
        if matches!(self.stage, Stage::Ready | Stage::Ended) {
            return frame.child(self.work(cx)).into_any_element();
        }
        let body = match &self.stage {
            Stage::Connecting => {
                let address = self.goal.as_ref().map(Goal::address).unwrap_or_default();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(self.strip(cx))
                    .child(page_text(
                        PAGE,
                        tr!(
                            "Connecting to {address} through {host}\u{2026}",
                            address = address,
                            host = self.via
                        ),
                    ))
                    .child(
                        div().flex().child(
                            Workspace::button(
                                "db-cancel",
                                "",
                                tr!(button, ctx = "session tree", "Cancel"),
                                false,
                            )
                            .debug_selector(|| "db-cancel".into())
                            .on_click(cx.listener(|v, _, _, cx| v.stop_connecting(cx))),
                        ),
                    )
                    .into_any_element()
            }
            Stage::Certificate { info, armed, .. } => {
                self.certificate_card(info, *armed, cx).into_any_element()
            }
            Stage::Changed(card, _) => card.clone().into_any_element(),
            _ => self.form(cx),
        };
        let page = frame
            .overflow_y_scroll()
            .flex()
            .justify_center()
            .items_start()
            .child(div().w_full().max_w(px(640.0)).px_6().py_6().child(body));
        self.scroll.wrap(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_columns_in_sight_are_drawn() {
        let w = [100.0; 50];
        assert_eq!(in_sight(&w, 0.0, 250.0), (0..3, 0.0));
        assert_eq!(in_sight(&w, 130.0, 250.0), (1..4, 30.0));
        assert_eq!(in_sight(&w, 4900.0, 250.0), (49..50, 0.0));
        assert_eq!(in_sight(&w, 99_999.0, 250.0).0, 49..50);
        assert_eq!(in_sight(&[], 0.0, 250.0), (0..0, 0.0));
    }

    #[test]
    fn a_column_is_as_wide_as_its_values_within_limits() {
        let column = |name: &str| Column {
            name: name.into(),
            kind: 25,
        };
        let cell = |s: &str| {
            Some(myxterm_db::rows::Cell {
                text: s.into(),
                whole: s.len() as u32,
                odd: false,
            })
        };
        let rows: Vec<Row> = vec![vec![cell("x"), cell(&"y".repeat(5000)), None].into()];
        let w = widths(&[column("a"), column("b"), column(&"n".repeat(20))], &rows);
        assert_eq!((w[0], w[1]), (MIN_W, MAX_W));
        assert!(w[2] > 150.0 && w[2] < MAX_W);
    }
}
