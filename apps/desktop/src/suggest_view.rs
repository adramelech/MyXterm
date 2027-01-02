//! Command suggestions in a pane (TERM-147): the rest of the line in grey after the cursor, and a small list on a key.
//! What may be offered is decided in `myxterm-suggest`; here is what this pane knows for sure, the drawing and the keys.
//!
//! A suggestion shows only when two independent sources agree on what is typed: the keys that were sent
//! ([`crate::cmd_history::LineBuffer`]) and the cells between the prompt's end mark (OSC 133 B) and the cursor. That
//! also says that the shell echoes, that no full-screen program runs and that the cursor is at the end. After a key
//! only the shell understands (Tab, arrows, its history search) the line is not followed any more, and nothing is
//! offered before the next one: what such a key did arrives later than the key, so the screen alone can't be trusted.
//!
//! The grey text is painted over the grid like the line times. It is not in the grid, so copy, find, logs, recordings
//! and saved output never have it.

use super::*;
use myxterm_suggest::{self as suggest, Mode, Whereabouts, place};
use std::sync::Arc;

/// Rows of the list: what one look takes in, without scrolling.
const LIST: usize = 8;
const LIST_W: f32 = 520.0;
const LIST_ROW: f32 = 22.0;
/// How far back a line is read from the screen at Enter, in cells.
const SCREEN_LINE: usize = 1024;

/// The key-context flag of a terminal while suggestions are on: the list's key works there, else it is the program's.
pub(crate) const FLAG: &str = "command_suggestions";

#[cfg(not(test))]
static MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(test)]
thread_local! {
    /// The choice for one test's thread only: tests running at once never see each other's.
    static MODE_IN_TEST: std::cell::Cell<Mode> = const { std::cell::Cell::new(Mode::Off) };
}

/// "Command suggestions" (Settings > Terminal), app-wide, a policy lock already counted as off.
pub(crate) fn set_mode(mode: Mode) {
    #[cfg(test)]
    MODE_IN_TEST.with(|m| m.set(mode));
    #[cfg(not(test))]
    MODE.store(mode as u8, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn mode() -> Mode {
    #[cfg(test)]
    return MODE_IN_TEST.with(|m| m.get());
    #[cfg(not(test))]
    match MODE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => Mode::Off,
        1 => Mode::Key,
        _ => Mode::Typing,
    }
}

/// The snippets that may be offered, one line each. Filled only while suggestions are on.
#[derive(Default)]
pub(crate) struct SnippetLines {
    lines: Vec<String>,
    revision: u64,
}

impl gpui::Global for SnippetLines {}

pub(crate) fn set_snippets(lines: Vec<String>, cx: &mut App) {
    let s = cx.default_global::<SnippetLines>();
    s.lines = lines;
    s.revision += 1;
}

#[cfg(test)]
pub(crate) fn snippets_for_test(cx: &App) -> Vec<String> {
    snippets(cx).map(str::to_owned).collect()
}

/// Grows with every change of the history and of the snippets.
fn revision(cx: &App) -> (u64, u64) {
    (
        cx.try_global::<crate::cmd_history::History>()
            .map_or(0, |h| h.revision()),
        cx.try_global::<SnippetLines>().map_or(0, |s| s.revision),
    )
}

fn commands<'a>(host: &'a str, cx: &'a App) -> impl Iterator<Item = &'a str> {
    cx.try_global::<crate::cmd_history::History>()
        .into_iter()
        .flat_map(|h| h.entries())
        .filter(move |e| e.here.as_deref() == Some(host))
        .map(|e| e.text.as_str())
}

fn snippets(cx: &App) -> impl Iterator<Item = &str> {
    cx.try_global::<SnippetLines>()
        .into_iter()
        .flat_map(|s| s.lines.iter().map(String::as_str))
}

/// The last question and its answer, so a frame that changed nothing looks nothing up.
struct Asked {
    typed: String,
    revision: (u64, u64),
    rest: Option<SharedString>,
}

struct List {
    typed: String,
    items: Vec<(SharedString, suggest::From)>,
    selected: usize,
}

/// A pane's part of the feature.
#[derive(Default)]
pub(super) struct State {
    place: Whereabouts,
    /// Which host's commands belong here (made when first needed).
    host: Option<Arc<str>>,
    asked: Option<Asked>,
    /// The grey text of the last frame: only what is on screen can be taken.
    shown: Option<SharedString>,
    list: Option<List>,
}

/// The grey text of one frame.
pub(super) struct Grey {
    cursor: (u16, u16),
    text: String,
}

impl TerminalView {
    /// The host whose commands are offered here, as the pane was opened: the whole way there, so the same address
    /// behind another jump host is another host. The computer's own shells have one key per shell (WSL and
    /// PowerShell are two places), and one per tab where tabs keep their own history (discussion #473).
    fn suggest_host(&mut self) -> Arc<str> {
        if let Some(h) = &self.sg.host {
            return h.clone();
        }
        // l10n: not-ui keys compared with each other, never shown
        let host: Arc<str> = match &self.identity {
            Identity::Local { shell } => {
                format!("local\n{shell}\n{}", self.history.as_deref().unwrap_or("")).into()
            }
            Identity::Ssh(t) => {
                format!("ssh\n{}\n{}", t.place(), t.jump.as_deref().unwrap_or("")).into()
            }
            Identity::Mosh { label, .. } => format!("mosh\n{label}").into(),
            Identity::Pod { place } => format!("pod\n{}", place.name).into(),
            Identity::Serial { port, .. } => format!("serial\n{port}").into(),
            Identity::Rlogin(p) => {
                let via = p.via.as_ref().map_or("", |v| v.name.as_str());
                format!("rlogin\n{}\n{via}", p.place()).into()
            }
            Identity::Telnet { host, port, via } => match via {
                Some(v) => format!("telnet\n{host}\n{port}\n{}", v.name).into(),
                None => format!("telnet\n{host}\n{port}").into(),
            },
        };
        self.sg.host = Some(host.clone());
        host
    }

    /// A new session in this pane: it starts on its own host again.
    pub(super) fn suggest_reset(&mut self) {
        self.sg = State::default();
    }

    /// The shell is on the computer this session was opened to, for all that is known.
    pub(super) fn suggest_at_home(&self) -> bool {
        self.sg.place.at_home()
    }

    /// The shell named the host it runs on (OSC 7).
    pub(super) fn suggest_reported(&mut self, host: &str) {
        self.sg.place.reported(host);
    }

    /// `bytes` are about to be sent and end the line `text` if the keys told it, `was_empty`: nothing was on it.
    /// Returns the host the command belongs to when that is sure. Runs once per Enter, whatever the setting: turned
    /// on later, a pane that went to another host must not offer this one's commands there.
    pub(super) fn suggest_line_sent(
        &mut self,
        bytes: &[u8],
        text: Option<&str>,
        was_empty: bool,
    ) -> Option<Arc<str>> {
        if was_empty && bytes == b"\r" {
            return None;
        }
        // Before the line itself counts: `ssh web1` is a command of this host.
        let here = text
            .filter(|t| self.sg.place.at_home() && self.session.at_prompt(t).is_some())
            .map(|_| self.suggest_host());
        let shown = self.session.prompt_input(SCREEN_LINE);
        let at_prompt = shown.is_some();
        let left = match text {
            Some(t) => place::leaves(t),
            // The keys don't tell. At a marked prompt the screen shows it, unless the echo is still under way.
            None => match shown {
                Some(line) => line.is_empty() || place::leaves(&line),
                None => self
                    .session
                    .line_before_cursor(SCREEN_LINE)
                    .is_some_and(|l| place::mentions(&l.text)),
            },
        };
        let ahead = bytes.len() > 1
            && std::str::from_utf8(bytes)
                .is_ok_and(|s| s.contains(['\r', '\n']) && place::mentions(s));
        if left || ahead {
            self.suggest_left(at_prompt && !ahead);
        }
        here
    }

    /// Back on the first host the shell may report the very folder it was in before: that report has to come through.
    fn suggest_left(&mut self, at_prompt: bool) {
        self.sg.place.left(at_prompt);
        self.session.expect_cwd();
    }

    /// A paste with line breaks runs its lines.
    pub(super) fn suggest_pasted(&mut self, text: &str) {
        self.sg.list = None;
        if text.contains(['\r', '\n']) && place::leaves(&text.replace('\r', "\n")) {
            self.suggest_left(false);
        }
    }

    fn suggest_mode(&self) -> Mode {
        match mode() {
            Mode::Off => Mode::Off,
            m => m.in_pane(
                false,
                crate::admin::strict_paste(self.link.prod(), self.admin()),
            ),
        }
    }

    /// What is typed at the prompt, if that is sure and text may go in there now.
    fn suggest_prompt(&self, cx: &App) -> Option<myxterm_terminal::AtPrompt> {
        let typed = self.line_buf.sure_text()?;
        if !self.sg.place.at_home() || self.member || self.suggest_busy(cx) {
            return None;
        }
        self.session.at_prompt(typed)
    }

    /// Something else has the pane's keys, or nothing may be typed.
    fn suggest_busy(&self, cx: &App) -> bool {
        self.exited
            || self.marked.is_some()
            || self.pending_paste.is_some()
            || self.link_card.is_some()
            || self.link_focus.is_some()
            || self.upload_asks()
            || !self.can_take_input(cx)
    }

    /// Finds the grey text for what is typed now; `None` where there is none to show.
    fn suggest_rest(&mut self, cx: &App) -> Option<(SharedString, myxterm_terminal::AtPrompt)> {
        // Cheap answers first: nothing here takes the terminal's lock unless a line is being typed.
        if self.suggest_mode() != Mode::Typing
            || self.sg.list.is_some()
            || (self.line_buf.sure_text()).is_none_or(|t| t.trim().is_empty())
        {
            return None;
        }
        let at = self.suggest_prompt(cx)?;
        // fish, zsh-autosuggestions and the like draw their own; a right prompt has the place too.
        if at.text_after {
            return None;
        }
        let typed = self.line_buf.sure_text()?;
        let revision = revision(cx);
        if let Some(a) = &self.sg.asked
            && a.typed == typed
            && a.revision == revision
        {
            return Some((a.rest.clone()?, at));
        }
        let typed = typed.to_owned();
        let host = self.suggest_host();
        let rest = suggest::rest(&typed, commands(&host, cx), snippets(cx))
            .map(|r| SharedString::from(r.to_owned()));
        self.sg.asked = Some(Asked {
            typed,
            revision,
            rest: rest.clone(),
        });
        Some((rest?, at))
    }

    /// The grey text of this frame, drawn on `snap`.
    pub(super) fn suggest_grey(
        &mut self,
        snap: &Snapshot,
        focused: bool,
        cx: &App,
    ) -> Option<Grey> {
        self.sg.shown = None;
        if !focused || mode() != Mode::Typing || snap.display_offset != 0 {
            return None;
        }
        let (rest, at) = self.suggest_rest(cx)?;
        let cursor = snap.cursor.filter(|c| c.visible)?;
        // Output came in between the two looks at the screen: the next frame shows it.
        if (usize::from(cursor.col), usize::from(cursor.row)) != (at.col, at.row) {
            return None;
        }
        // The last cell stays free for the scrollbar; the line times have the end of the row where they are on.
        let times = if self.line_times { 14 } else { 0 };
        let text = cut(&rest, at.room.saturating_sub(1 + times))?;
        self.sg.shown = Some(rest);
        Some(Grey {
            cursor: (cursor.col, cursor.row),
            text,
        })
    }

    /// Closes a list whose pane lost the keyboard or whose line changed under it. Once a frame while one is open.
    pub(super) fn suggest_check_list(&mut self, focused: bool, cx: &App) {
        if let Some(l) = &self.sg.list
            && (!focused
                || self.line_buf.sure_text() != Some(l.typed.as_str())
                || self.suggest_prompt(cx).is_none())
        {
            self.sg.list = None;
        }
    }

    pub(super) fn suggest_close_list(&mut self) {
        self.sg.list = None;
    }

    /// The list's key: opens it, or says why there is none. A second press closes it.
    pub(super) fn suggest_command(
        &mut self,
        _: &SuggestCommand,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sg.list.take().is_some() {
            cx.notify();
            return;
        }
        match self.suggest_offers(cx) {
            Ok(list) => {
                self.session.scroll_to_bottom();
                self.break_note = None;
                self.sg.list = Some(list);
                cx.notify();
            }
            Err(why) => self.say(why, cx),
        }
    }

    fn suggest_offers(&mut self, cx: &App) -> Result<List, &'static str> {
        use myxterm_l10n::tr;
        if self.suggest_mode() == Mode::Off {
            return Err(tr!("Command suggestions are off (Settings > Terminal)"));
        }
        if self.member {
            return Err(tr!("No suggestions while several panes get what you type"));
        }
        if self.suggest_busy(cx) {
            return Err(tr!("This terminal can't take input right now"));
        }
        if !self.sg.place.at_home() {
            return Err(tr!(
                "No suggestions: this shell may be on another host now (its OSC 7 report would tell)"
            ));
        }
        if self.suggest_prompt(cx).is_none() {
            return Err(tr!(
                "No suggestions: they need prompt marks (OSC 133) and a line typed without Tab or arrow keys"
            ));
        }
        let typed = self.line_buf.sure_text().unwrap_or_default().to_owned();
        let host = self.suggest_host();
        let items: Vec<_> = suggest::list(&typed, commands(&host, cx), snippets(cx), LIST)
            .into_iter()
            .map(|(t, from)| (SharedString::from(t.to_owned()), from))
            .collect();
        if items.is_empty() {
            return Err(tr!(
                "No command of this host and no snippet starts like this"
            ));
        }
        Ok(List {
            typed,
            items,
            selected: 0,
        })
    }

    /// The rest of a chosen command goes in as a paste does (paste guard, bracketed paste, held keys dropped), never
    /// with Enter.
    fn suggest_take(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        self.sg.shown = None;
        self.sg.list = None;
        !text.is_empty()
            && !text.chars().any(char::is_control)
            && self.insert_command(text, cx).is_ok()
    }

    fn suggest_take_row(&mut self, i: usize, cx: &mut Context<Self>) {
        self.suggest_check_list(true, cx);
        if let Some(l) = self.sg.list.take()
            && let Some(rest) = l.items.get(i).and_then(|(t, _)| t.strip_prefix(&l.typed))
        {
            self.suggest_take(rest, cx);
        }
        cx.notify();
    }

    /// The keys of the list and of the grey text. `false`: the key goes on to the shell as always.
    pub(super) fn suggest_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform);
        if self.sg.list.is_some() {
            // The line may have changed since the last frame.
            self.suggest_check_list(true, cx);
        }
        if let Some(l) = &mut self.sg.list {
            cx.notify();
            match k.key.as_str() {
                "up" if plain => l.selected = l.selected.saturating_sub(1),
                "down" if plain => l.selected = (l.selected + 1).min(l.items.len() - 1),
                "enter" if plain => {
                    // The Enter that ran the last command, still held, is no choice.
                    if !crate::held_key::held(ev, cx) {
                        let i = l.selected;
                        self.suggest_take_row(i, cx);
                    }
                }
                "escape" if plain => self.sg.list = None,
                _ => {
                    self.sg.list = None;
                    return false;
                }
            }
            return true;
        }
        if self.sg.shown.is_none() {
            return false;
        }
        let word = if mac_keys() {
            m.alt && !(m.control || m.shift || m.platform)
        } else {
            m.control && !(m.alt || m.shift || m.platform)
        };
        let all = plain && matches!(k.key.as_str(), "right" | "end");
        if !(all || (word && k.key == "right")) {
            return false;
        }
        // What was drawn must still be true: the shell may have written since.
        let Some(shown) = self.sg.shown.take() else {
            return false;
        };
        if self.suggest_rest(cx).is_none_or(|(rest, _)| rest != shown) {
            return false;
        }
        let text = if all {
            shown.as_ref()
        } else {
            suggest::next_word(&shown)
        };
        self.suggest_take(text, cx)
    }

    /// The list, under the cursor's row or over it, never over the line itself.
    pub(super) fn suggest_overlay(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let l = self.sg.list.as_ref()?;
        let b = self.bounds?;
        let (col, row) = self.last_cursor?;
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        let width = LIST_W.min(w - 16.0).max(0.0);
        let left = (f32::from(self.pad.0) + f32::from(self.cell.0) * f32::from(col))
            .min(w - width - 8.0)
            .max(8.0);
        let line = f32::from(self.pad.1) + f32::from(self.cell.1) * f32::from(row);
        let under = line + f32::from(self.cell.1) + 2.0;
        let need = LIST_ROW * (l.items.len() as f32 + 1.0) + 10.0;
        let title = myxterm_l10n::tr!(ctx = "setting name", "Command suggestions");
        let mut rows = div()
            .id("suggest-rows")
            .role(gpui::Role::List)
            .aria_label(title)
            .flex()
            .flex_col();
        for (i, (text, from)) in l.items.iter().enumerate() {
            let on = i == l.selected;
            let snippet = matches!(from, suggest::From::Snippet);
            let tag = myxterm_l10n::tr!(ctx = "command suggestions", "Snippet");
            let said = if snippet {
                SharedString::from(format!("{text}, {tag}"))
            } else {
                text.clone()
            };
            rows = rows.child(
                div()
                    .id(("suggest-row", i))
                    .debug_selector(move || format!("suggest-row-{i}"))
                    .role(gpui::Role::ListItem)
                    .aria_label(said)
                    .aria_selected(on)
                    .h(px(LIST_ROW))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_SM))
                    // Not by colour alone.
                    .border_l_2()
                    .border_color(if on {
                        c(color::ACCENT)
                    } else {
                        gpui::transparent_black()
                    })
                    .when(on, |d| d.bg(c(color::SELECTED)))
                    .hover(|s| s.bg(c(color::HOVER)))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font(theme::mono_font())
                            .text_color(c(color::TEXT))
                            .child(text.clone()),
                    )
                    .when(snippet, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(tag),
                        )
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.suggest_take_row(i, cx);
                        }),
                    ),
            );
        }
        Some(
            div()
                .id("suggest-list")
                .debug_selector(|| "suggest-list".into())
                .absolute()
                .left(px(left))
                .w(px(width))
                .map(|d| {
                    if under + need <= h || line < need {
                        d.top(px(under))
                    } else {
                        d.top(px(line - need - 2.0))
                    }
                })
                .occlude()
                .p(px(4.0))
                .rounded(px(size::R_LG))
                .border_1()
                .border_color(c(color::BORDER))
                .bg(c(color::RAISED))
                .text_size(px(size::UI_SECONDARY))
                .child(rows)
                .child(
                    div()
                        .h(px(LIST_ROW))
                        .px_2()
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(myxterm_l10n::tr!(
                            "Enter puts it on the line without running it · Esc closes"
                        )),
                )
                .into_any_element(),
        )
    }

    #[cfg(test)]
    pub(crate) fn suggested_for_test(&self) -> Option<String> {
        self.sg.shown.as_ref().map(|s| s.to_string())
    }

    #[cfg(test)]
    pub(crate) fn suggest_list_for_test(&self) -> Option<(Vec<String>, usize)> {
        let l = self.sg.list.as_ref()?;
        Some((
            l.items.iter().map(|(t, _)| t.to_string()).collect(),
            l.selected,
        ))
    }
}

/// `text` in at most `cells` cells, with "…" where it goes on. `None` where not even two characters fit.
fn cut(text: &str, cells: usize) -> Option<String> {
    let width = |c: char| UnicodeWidthChar::width(c).unwrap_or(0);
    if cells < 3 {
        return None;
    }
    if text.chars().map(width).sum::<usize>() <= cells {
        return Some(text.to_owned());
    }
    let mut used = 0;
    let mut out: String = text
        .chars()
        .take_while(|c| {
            used += width(*c);
            used < cells
        })
        .collect();
    out.push('…');
    Some(out)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    grey: &Grey,
    snap: &Snapshot,
    palette: &Palette,
    origin: Point<Pixels>,
    font: gpui::Font,
    font_size: Pixels,
    (cell_w, line_h): (Pixels, Pixels),
    window: &mut Window,
    cx: &mut App,
) {
    let (col, row) = grey.cursor;
    // The grid was resized for this very frame: the cursor is elsewhere.
    if !(snap.cursor).is_some_and(|c| (c.col, c.row) == grey.cursor) {
        return;
    }
    let Some(first) = grey.text.chars().next().map(char::len_utf8) else {
        return;
    };
    let run = |len, colour| TextRun {
        len,
        font: font.clone(),
        color: lit(colour),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    // The first character is under the filled cursor.
    let runs = [
        run(first, palette.cursor_text),
        run(grey.text.len() - first, crate::line_times::colour(palette)),
    ];
    let runs = &runs[..if grey.text.len() == first { 1 } else { 2 }];
    paint_text(
        &grey.text,
        runs,
        origin.x + cell_w * f32::from(col),
        origin.y + line_h * f32::from(row),
        cell_w,
        line_h,
        font_size,
        window,
        cx,
    );
}

#[cfg(test)]
#[path = "suggest_tests.rs"]
mod tests;
