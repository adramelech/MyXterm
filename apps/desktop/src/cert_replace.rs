//! The hard stop of a changed certificate and the way to trust the new one (CERT_REPLACE.md; the rules are those of
//! `auth_card/replace.rs` for SSH host keys). Three acts on the card that compared the two certificates, nothing shorter:
//!
//! 1. **Replace certificate…**, never the default.
//! 2. The confirm step asks for the last three pairs of the presented fingerprint (PROD, or "Always type the
//!    fingerprint"), or else for a tick.
//! 3. **Replace certificate**, not before the warning has been visible in the focused window for [`MIN_CONFIRM`]: from
//!    the step where the pairs are typed, elsewhere from the stop, plus [`MIN_STEP`] of the step.
//!
//! Only the certificate of the failed handshake is written, and only over the one the card showed
//! ([`PinStore::replace_seen`]). It connects to nothing: whoever shows the card goes back to where the user signs in.

use crate::auth_card::{KeyAt, KeyGuard};
use crate::host_key_rule::HostKeyRule;
use crate::remote_view::chrome;
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace};
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyDownEvent, KeyboardButton, ParentElement, Render, Role, Styled, Task, Toggled, Window, div,
    prelude::*, px,
};
use myxterm_l10n::tr;
use myxterm_tlstrust::pins::{PinStore, Swap};
use myxterm_tlstrust::{CertInfo, CertPin, fingerprint_hex};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MIN_CONFIRM: Duration = Duration::from_secs(5);
const MIN_STEP: Duration = Duration::from_secs(1);
/// How many bytes of the fingerprint's end are typed: three, as the six characters of a host key.
const TYPED: usize = 3;

/// Whose certificate changed, and what the card says about it.
pub(crate) struct Changed {
    /// Where it is pinned.
    pub scope: String,
    pub host: String,
    pub port: u16,
    pub file: Option<PathBuf>,
    /// As the card names it.
    pub address: String,
    pub pinned: [u8; 32],
    pub presented: Box<CertInfo>,
    /// The tab's session is PROD.
    pub prod: bool,
    /// The first sentence, in the language of the moment.
    pub lead: Box<dyn Fn() -> String>,
    /// A computer that made this certificate itself: Windows renews it.
    pub windows: bool,
}

pub(crate) enum CertReplaceEvent {
    /// The presented certificate is trusted now.
    Replaced,
    /// Back, without a change.
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    TooSoon,
    Mismatch,
    NotTicked,
}

struct Confirm {
    typed: Option<Entity<TextInput>>,
    ticked: bool,
    seen: Option<Instant>,
    /// Why the last press did nothing.
    why: Option<Why>,
    _ready: Option<Task<()>>,
}

enum Stage {
    Stop,
    Confirm(Confirm),
    Writing(#[allow(dead_code)] Task<()>),
}

pub(crate) struct CertReplace {
    what: Changed,
    stage: Stage,
    guard: KeyGuard,
    /// Tab put the keyboard where it is, not a click.
    tabbed: bool,
    /// When this stop was first drawn in the focused window.
    seen: Option<Instant>,
    refused: Option<String>,
    root: FocusHandle,
    tick: FocusHandle,
    buttons: [FocusHandle; 2],
}

impl EventEmitter<CertReplaceEvent> for CertReplace {}

impl Focusable for CertReplace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.root.clone()
    }
}

/// `AB:CD:EF` of a fingerprint.
fn end_of(sha256: &[u8; 32]) -> String {
    let all = fingerprint_hex(sha256);
    all[all.len() - (TYPED * 3 - 1)..].to_string()
}

/// The digits decide, not how they are written.
fn same_digits(typed: &str, shown: &str) -> bool {
    let digits = |s: &str| -> String {
        s.chars()
            .filter(|c| !matches!(c, ':' | ' '))
            .map(|c| c.to_ascii_uppercase())
            .collect()
    };
    digits(typed) == digits(shown)
}

impl CertReplace {
    pub fn new(what: Changed, cx: &mut Context<Self>) -> CertReplace {
        CertReplace {
            what,
            stage: Stage::Stop,
            guard: KeyGuard::new(cx.background_executor().now()),
            tabbed: false,
            seen: None,
            refused: None,
            root: cx.focus_handle(),
            tick: cx.focus_handle(),
            buttons: [cx.focus_handle(), cx.focus_handle()],
        }
    }

    fn types(&self, cx: &App) -> bool {
        self.what.prod || HostKeyRule::of(cx).types_certificate(&self.what.host, self.what.port)
    }

    fn go(&mut self, stage: Stage, cx: &mut Context<Self>) {
        self.stage = stage;
        self.guard = KeyGuard::new(cx.background_executor().now());
        self.tabbed = false;
        cx.notify();
    }

    /// What had the keyboard is about to go.
    fn keep_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.root.contains_focused(window, cx) {
            window.focus(&self.root, cx);
        }
    }

    /// Act 1.
    pub(crate) fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Stop) {
            return;
        }
        self.keep_focus(window, cx);
        self.refused = None;
        self.show_confirm(cx);
    }

    fn show_confirm(&mut self, cx: &mut Context<Self>) {
        let typed = self.types(cx).then(|| {
            cx.new(|cx| {
                TextInput::new(tr!("type the characters shown"), "", cx)
                    .mono()
                    .max_len(16)
            })
        });
        let confirm = Confirm {
            typed,
            ticked: false,
            seen: None,
            why: None,
            _ready: None,
        };
        self.go(Stage::Confirm(confirm), cx);
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.stage {
            Stage::Stop => {
                self.keep_focus(window, cx);
                cx.emit(CertReplaceEvent::Left)
            }
            Stage::Confirm(_) => {
                self.keep_focus(window, cx);
                self.go(Stage::Stop, cx);
            }
            Stage::Writing(_) => {}
        }
    }

    /// From when on act 3 may run; `None`: not seen yet.
    fn from(&self, confirm: &Confirm, cx: &App) -> Option<Instant> {
        let step = confirm.seen?;
        if self.types(cx) {
            return Some(step + MIN_CONFIRM);
        }
        Some((step + MIN_STEP).max(self.seen? + MIN_CONFIRM))
    }

    fn check(&self, cx: &App) -> Result<(), Why> {
        let Stage::Confirm(confirm) = &self.stage else {
            return Err(Why::TooSoon);
        };
        let now = cx.background_executor().now();
        if self.from(confirm, cx).is_none_or(|t| now < t) {
            return Err(Why::TooSoon);
        }
        match &confirm.typed {
            Some(t) if same_digits(&t.read(cx).text(), &end_of(&self.what.presented.sha256)) => {
                Ok(())
            }
            Some(_) => Err(Why::Mismatch),
            None if self.types(cx) => Err(Why::Mismatch),
            None if confirm.ticked => Ok(()),
            None => Err(Why::NotTicked),
        }
    }

    /// Act 3.
    fn replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let check = self.check(cx);
        let Stage::Confirm(confirm) = &mut self.stage else {
            return;
        };
        if let Err(why) = check {
            confirm.why = Some(why);
            cx.notify();
            return;
        }
        let w = &self.what;
        let (scope, host, port) = (w.scope.clone(), w.host.clone(), w.port);
        let (seen, new) = (CertPin(w.pinned), CertPin(w.presented.sha256));
        let file = w.file.clone();
        self.keep_focus(window, cx);
        let work = cx.background_spawn(async move {
            let Some(file) = file else {
                return Err(None);
            };
            PinStore::open(&file)
                .and_then(|mut s| s.replace_seen(&scope, &host, port, seen, new))
                .map_err(|e| Some(e.to_string()))
        });
        let task = cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |v, cx| {
                match done {
                    Ok(Swap::Replaced) => {
                        v.log("replaced by the user");
                        return cx.emit(CertReplaceEvent::Replaced);
                    }
                    // Another tab replaced it with this very certificate.
                    Ok(Swap::AlreadyThis) => return cx.emit(CertReplaceEvent::Replaced),
                    Ok(Swap::Another) => {
                        v.log("not replaced, another one is recorded");
                        v.refused = Some(tr!(
                        safety,
                        "Nothing was replaced: another certificate is recorded for this host now. Go back and connect again to check it."
                    ).into())
                    }
                    Err(e) => v.refused = Some(tr!(
                        safety,
                        "The certificate wasn't replaced: {why}",
                        why = e.unwrap_or_else(|| tr!(ctx = "data folder", "no data folder").into())
                    )),
                }
                v.go(Stage::Stop, cx);
            });
        });
        self.go(Stage::Writing(task), cx);
    }

    /// For the app log. No secret: a host and two fingerprints.
    fn log(&self, what: &str) {
        let when = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S%:z"); // l10n: not-ui log time
        let w = &self.what;
        // l10n: not-ui log text
        eprintln!(
            "myxterm: {when} certificate of {} {}:{} {what}: {} -> {}",
            w.scope,
            w.host,
            w.port,
            fingerprint_hex(&w.pinned),
            fingerprint_hex(&w.presented.sha256)
        );
    }

    // ---- keys and clicks --------------------------------------------------------------------------------------------

    fn stops(&self, cx: &App) -> Vec<FocusHandle> {
        let mut v = Vec::new();
        match &self.stage {
            Stage::Confirm(confirm) => v.push(match &confirm.typed {
                Some(t) => t.focus_handle(cx),
                None => self.tick.clone(),
            }),
            Stage::Writing(_) => return v,
            Stage::Stop => {}
        }
        v.extend(self.buttons.iter().cloned());
        v
    }

    pub fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.stops(cx);
        let at = stops.iter().position(|h| h.is_focused(window));
        if let Some(i) = crate::session_editor::step(stops.len(), at, !back) {
            window.focus(&stops[i], cx);
            self.tabbed = true;
            cx.notify();
        }
    }

    /// Every key of the card, before its controls see it. The view that shows the card calls it from its capture
    /// phase, so that keys on the way to the desktop or the server count as typing too.
    pub fn key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            self.guard.armed = false;
            return;
        }
        let at =
            if self.tick.is_focused(window) || self.buttons.iter().any(|b| b.is_focused(window)) {
                KeyAt::Control
            } else if self.root.contains_focused(window, cx) && !self.root.is_focused(window) {
                KeyAt::Field
            } else {
                KeyAt::Card
            };
        let key = k.key.as_str();
        let now = cx.background_executor().now();
        let mut pass = self.guard.key(now, key, ev.is_held, at != KeyAt::Field, at);
        // Only Tab makes a button the keyboard's, not a click that was refused.
        if at == KeyAt::Control && matches!(key, "enter" | "space") && !self.tabbed {
            pass = false;
            self.guard.armed = false;
        }
        match key {
            "tab" if pass => {
                self.tab(k.modifiers.shift, window, cx);
                pass = false;
            }
            "escape" if pass => {
                self.back(window, cx);
                pass = false;
            }
            _ => {}
        }
        if !pass {
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn click(&mut self, ev: &ClickEvent, safe: bool, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let keyboard = ev.is_keyboard();
        ev.click_count() <= 1 && ((safe && !keyboard) || self.guard.click(now, keyboard))
    }

    // ---- drawing ----------------------------------------------------------------------------------------------------

    /// The waits begin where the card is really seen. A host that became PROD meanwhile asks for the stricter step.
    fn drawn(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let active = window.is_window_active();
        if active {
            self.seen.get_or_insert(now);
        }
        let types = self.types(cx);
        if matches!(&self.stage, Stage::Confirm(k) if types && k.typed.is_none()) {
            self.show_confirm(cx);
        }
        let Stage::Confirm(confirm) = &mut self.stage else {
            return;
        };
        if confirm.seen.is_some() || !active {
            return;
        }
        confirm.seen = Some(now);
        let from = match &self.stage {
            Stage::Confirm(confirm) => self.from(confirm, cx),
            _ => None,
        };
        let wait = from.map_or(MIN_CONFIRM, |t| t.saturating_duration_since(now));
        let timer = cx.background_executor().timer(wait);
        let ready = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        });
        if let Stage::Confirm(confirm) = &mut self.stage {
            confirm._ready = Some(ready);
        }
    }

    fn button(
        &self,
        i: usize,
        id: &'static str,
        label: &'static str,
        kind: ButtonKind,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let safe = id == "cert-back";
        Workspace::button_kind(id, "", label, kind)
            .role(Role::Button)
            .aria_label(label)
            .track_focus(&self.buttons[i])
            .debug_selector(move || id.to_string())
            .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                if v.click(ev, safe, cx) {
                    f(v, window, cx)
                }
            }))
    }

    fn mono(text: String) -> gpui::Div {
        div()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY))
            .child(crate::rdp_view::fingerprint_text(&text))
            .font_family(theme::MONO_FONT)
    }

    fn trusted(&self) -> gpui::Div {
        Self::mono(tr!(
            "Trusted:   {fingerprint}",
            fingerprint = fingerprint_hex(&self.what.pinned)
        ))
    }

    fn stop_body(&self, cx: &mut Context<Self>) -> gpui::Div {
        let back = self.button(
            0,
            "cert-back",
            tr!(button, ctx = "changed certificate card", "Back"),
            ButtonKind::Primary,
            cx,
            Self::back,
        );
        let replace = self.button(
            1,
            "cert-replace",
            tr!(
                button,
                ctx = "changed certificate card",
                "Replace certificate…"
            ),
            ButtonKind::Secondary,
            cx,
            Self::ask,
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note((self.what.lead)(), color::ERROR))
            .child(self.trusted())
            .child(crate::rdp_view::RdpView::cert_lines(&self.what.presented))
            .child(chrome::note(
                if self.what.windows {
                    tr!(
                        safety,
                        "Windows renews its own Remote Desktop certificate about every six months, so this can be normal. It can also be someone between you and the computer. Compare the fingerprint with the one on that computer before you replace it."
                    )
                } else {
                    tr!(
                        safety,
                        "A server gets a new certificate from time to time, so this can be normal. It can also be someone between you and the server. Compare the fingerprint with the one its administrator sees before you replace it."
                    )
                },
                color::TEXT_SECONDARY,
            ))
            .children(self.refused.clone().map(|r| {
                chrome::note(r, color::ERROR).debug_selector(|| "cert-refused".into())
            }))
            .child(div().flex().flex_wrap().gap_2().child(back).child(replace))
    }

    fn confirm_body(&self, confirm: &Confirm, cx: &mut Context<Self>) -> gpui::Div {
        let expected = end_of(&self.what.presented.sha256);
        let why = self.check(cx).err().map(|w| {
            // The line says also what to type, until something is typed.
            let empty = (confirm.typed.as_ref()).is_some_and(|t| t.read(cx).text().is_empty());
            if empty && confirm.why.is_none() {
                Why::Mismatch
            } else {
                w
            }
        });
        let typing = confirm.typed.is_some();
        // A confirmation: an unreviewed translation shows with its English original under it (l10n/README.md).
        let m = myxterm_l10n::modal(|| {
            (
                [
                    tr!(
                        safety,
                        "MyXterm will trust the presented certificate for {address} from now on, and no longer the old one. Go on only if you know why it changed, or its administrator confirmed the presented fingerprint.",
                        address = self.what.address
                    ),
                    if typing {
                        tr!(
                            safety,
                            "Type {expected} (the end of the presented fingerprint) to confirm:",
                            expected = expected.as_str()
                        )
                    } else {
                        tr!(safety, "I know why this certificate changed").into()
                    },
                ],
                match why {
                    None => String::new(),
                    Some(Why::TooSoon) if typing => tr!(
                        safety,
                        "Read the card first: the certificate can be replaced 5 seconds after this step is shown."
                    )
                    .into(),
                    Some(Why::TooSoon) => tr!(
                        safety,
                        "Read the card first: the certificate can be replaced 5 seconds after the warning appeared."
                    )
                    .into(),
                    Some(Why::Mismatch) => tr!(
                        safety,
                        "Type the characters {expected} from the presented fingerprint.",
                        expected = expected.as_str()
                    ),
                    Some(Why::NotTicked) => tr!(
                        safety,
                        "Tick the box first, if you know why the certificate changed."
                    )
                    .into(),
                },
            )
        });
        let ([lead, prompt], error) = m.text;
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(lead, color::TEXT))
            .child(self.trusted())
            .child(crate::rdp_view::RdpView::cert_lines(&self.what.presented));
        if let Some((texts, error)) = m.original {
            let all = texts.into_iter().chain([error]).collect();
            body = body.child(crate::lang::original_block(None, all));
        }
        body = match &confirm.typed {
            Some(t) => body.child(chrome::note(prompt, color::TEXT)).child(
                div()
                    .child(t.clone())
                    .debug_selector(|| "cert-typed".into()),
            ),
            None => body.child(self.tick_row(confirm.ticked, prompt, cx)),
        };
        let back = self.button(
            0,
            "cert-back",
            tr!(button, ctx = "changed certificate card", "Back"),
            ButtonKind::Secondary,
            cx,
            Self::back,
        );
        let replace = self
            .button(
                1,
                "cert-confirm",
                tr!(
                    button,
                    ctx = "changed certificate card",
                    "Replace certificate"
                ),
                ButtonKind::Danger,
                cx,
                Self::replace,
            )
            .when(why.is_some(), |d| d.opacity(0.6));
        body.child(div().flex().flex_wrap().gap_2().child(back).child(replace))
            .when(!error.is_empty(), |d| {
                d.child(
                    div()
                        .id("cert-why")
                        .role(Role::Status)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(if confirm.why.is_some() {
                            color::ERROR
                        } else {
                            color::TEXT_SECONDARY
                        }))
                        .child(error)
                        .debug_selector(|| "cert-why".into()),
                )
            })
    }

    fn tick_row(
        &self,
        on: bool,
        label: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        crate::workspace::focusable_flat(div().id("cert-tick"))
            .debug_selector(|| "cert-tick".into())
            .track_focus(&self.tick)
            .role(Role::CheckBox)
            .aria_label(label.clone())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(24.0))
            .px_1()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .on_click(cx.listener(|v, ev: &ClickEvent, _, cx| {
                // Enter ticks nothing; Space and clicks do.
                if matches!(ev, ClickEvent::Keyboard(k) if k.button == KeyboardButton::Enter) {
                    return;
                }
                if v.click(ev, false, cx)
                    && let Stage::Confirm(confirm) = &mut v.stage
                {
                    confirm.ticked = !confirm.ticked;
                    confirm.why = None;
                    cx.notify();
                }
            }))
            .child(crate::auth_card::check_mark(on))
            .child(div().min_w_0().child(label))
    }
}

impl Render for CertReplace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn(window, cx);
        let (title, body) = match &self.stage {
            Stage::Confirm(confirm) => (
                tr!(
                    safety,
                    ctx = "card title",
                    "Replace the trusted certificate?"
                ),
                self.confirm_body(confirm, cx),
            ),
            _ => (
                tr!(safety, ctx = "card title", "Certificate changed"),
                self.stop_body(cx),
            ),
        };
        let prod = self.what.prod
            || HostKeyRule::of(cx).is_prod_certificate(&self.what.host, self.what.port);
        div()
            .track_focus(&self.root)
            .on_any_mouse_down(cx.listener(|v, _, _, _| v.tabbed = false))
            .child(chrome::card_frame(prod, title.into(), body))
    }
}

/// On GPUI's test platform: a real window, a real pin file, a fake clock. "Not replaced" is read from the file.
#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, MouseButton, MouseUpEvent, TestAppContext, VisualTestContext};
    use myxterm_sessions::{Entry, Kind};
    use std::cell::RefCell;
    use std::rc::Rc;

    const HOST: &str = "win1.lab.example";
    const OLD: [u8; 32] = [1; 32];
    const NEW: [u8; 32] = [0xAB; 32];

    /// The tab's part: it hands every key to the card first.
    struct Tab {
        card: Entity<CertReplace>,
        focus: FocusHandle,
        _events: gpui::Subscription,
    }

    impl Render for Tab {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .track_focus(&self.focus)
                .capture_key_down(cx.listener(|t, ev: &KeyDownEvent, window, cx| {
                    t.card.clone().update(cx, |c, cx| c.key(ev, window, cx))
                }))
                .child(self.card.clone())
        }
    }

    struct Setup<'a> {
        card: Entity<CertReplace>,
        said: Rc<RefCell<Vec<&'static str>>>,
        file: PathBuf,
        cx: &'a mut VisualTestContext,
        _dir: crate::host_key_rule::TestDir,
    }

    fn cert(sha256: [u8; 32]) -> Box<CertInfo> {
        Box::new(CertInfo {
            subject: "CN=win1".into(),
            issuer: "CN=win1".into(),
            sans: Vec::new(),
            not_before: None,
            not_after: None,
            sha256,
            error: "unknown issuer".into(),
        })
    }

    fn setup<'a>(cx: &'a mut TestAppContext, prod: bool, sessions: &[Entry]) -> Setup<'a> {
        let all: Vec<&Entry> = sessions.iter().collect();
        cx.update(|cx| cx.set_global(HostKeyRule::new(Some(&all), false)));
        let dir = crate::host_key_rule::TestDir::new();
        let file = dir.known_hosts("").with_file_name("cert_pins.txt");
        let mut pins = PinStore::open(&file).expect("pins");
        assert!(pins.insert_new("rdp", HOST, 3389, CertPin(OLD)).unwrap());
        assert!(pins.insert_new("rdp", HOST, 3390, CertPin(OLD)).unwrap());
        let what = Changed {
            scope: "rdp".into(),
            host: HOST.into(),
            port: 3389,
            file: Some(file.clone()),
            address: format!("{HOST}:3389"),
            pinned: OLD,
            presented: cert(NEW),
            prod,
            lead: Box::new(|| "not the one you trusted".into()),
            windows: true,
        };
        let said = Rc::new(RefCell::new(Vec::new()));
        let log = said.clone();
        let (tab, cx) = cx.add_window_view(|window, cx| {
            let card = cx.new(|cx| CertReplace::new(what, cx));
            let events = cx.subscribe(&card, move |_, _, ev, _| {
                log.borrow_mut().push(match ev {
                    CertReplaceEvent::Replaced => "replaced",
                    CertReplaceEvent::Left => "left",
                })
            });
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Tab {
                card,
                focus,
                _events: events,
            }
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let card = tab.read_with(cx, |t, _| t.card.clone());
        Setup {
            card,
            said,
            file,
            cx,
            _dir: dir,
        }
    }

    impl Setup<'_> {
        fn wait(&mut self, ms: u64) {
            self.cx.executor().advance_clock(Duration::from_millis(ms));
            self.cx.run_until_parked();
        }

        fn shows(&mut self, id: &'static str) -> bool {
            self.at(id).is_some()
        }

        fn at(&mut self, id: &'static str) -> Option<gpui::Point<gpui::Pixels>> {
            let away = gpui::point(px(1.0), px(1.0));
            self.cx.simulate_mouse_move(away, None, Modifiers::none());
            self.cx.debug_bounds(id).map(|b| b.center())
        }

        fn click(&mut self, id: &'static str, count: usize) {
            let position = self.at(id).unwrap_or_else(|| panic!("{id} drawn"));
            self.cx.simulate_event(gpui::MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count: count,
                first_mouse: false,
            });
            self.cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count: count,
            });
            self.cx.run_until_parked();
        }

        /// Pressed and released (GPUI clicks a focused button on key up).
        fn keys(&mut self, keys: &'static str) {
            for key in keys.split(' ') {
                let keystroke = gpui::Keystroke::parse(key).expect("key");
                self.cx.simulate_event(KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                });
                self.cx.simulate_event(gpui::KeyUpEvent { keystroke });
                self.cx.run_until_parked();
            }
        }

        fn pin(&self) -> [u8; 32] {
            let pins = PinStore::open(&self.file).expect("pins");
            // The same host on another port is never touched.
            assert_eq!(pins.get("rdp", HOST, 3390), Some(CertPin(OLD)));
            pins.get("rdp", HOST, 3389).expect("pinned").0
        }

        fn type_end(&mut self, text: &'static str) {
            let field = self.card.read_with(self.cx, |c, _| match &c.stage {
                Stage::Confirm(k) => k.typed.clone().expect("a field"),
                _ => panic!("not at the confirm step"),
            });
            let handle = field.read_with(self.cx, |f, cx| f.focus_handle(cx));
            self.cx.update(|window, cx| window.focus(&handle, cx));
            field.update(self.cx, |f, cx| f.set_text("", cx));
            self.cx.simulate_input(text);
            self.cx.run_until_parked();
            assert_eq!(field.read_with(self.cx, |f, _| f.text().to_string()), text);
        }
    }

    #[gpui::test]
    fn a_tick_and_five_seconds_replace_it(cx: &mut TestAppContext) {
        let mut s = setup(cx, false, &[]);
        // Right under a click that was meant for something else.
        s.click("cert-replace", 1);
        assert!(!s.shows("cert-confirm"));
        s.wait(600);
        s.click("cert-replace", 1);
        assert!(s.shows("cert-confirm") && !s.shows("cert-typed"));
        s.wait(600);
        s.click("cert-tick", 1);
        s.wait(600);
        s.click("cert-confirm", 1);
        assert_eq!(s.pin(), OLD, "too soon");
        s.wait(4000);
        // The second half of a double click, then an unticked box.
        s.click("cert-confirm", 2);
        s.click("cert-tick", 1);
        s.click("cert-confirm", 1);
        assert_eq!((s.pin(), s.said.borrow().len()), (OLD, 0));
        s.click("cert-tick", 1);
        s.click("cert-confirm", 1);
        assert_eq!(s.pin(), NEW);
        assert_eq!(*s.said.borrow(), ["replaced"]);
    }

    /// PROD by the tab, by another session to the same computer, and for a gateway in front of a PROD computer.
    #[gpui::test]
    fn prod_types_the_end_of_the_fingerprint(cx: &mut TestAppContext) {
        let session = |host: &str, env: Option<&str>| Entry {
            id: host.into(),
            kind: Kind::Rdp,
            host: host.into(),
            environment: env.map(str::to_string),
            ..Entry::default()
        };
        let mut behind = session("inside.lab.example", Some("prod"));
        behind.desktop.gateway = Some(myxterm_sessions::RdpGateway {
            host: HOST.into(),
            port: Some(3389),
            ..Default::default()
        });
        for (prod, sessions) in [
            (true, vec![]),
            (false, vec![session(HOST, Some("prod"))]),
            (false, vec![behind]),
        ] {
            let mut s = setup(cx, prod, &sessions);
            s.wait(20_000);
            s.click("cert-replace", 1);
            assert!(s.shows("cert-typed") && !s.shows("cert-tick"));
            s.wait(600);
            s.type_end("ab:ab:ab");
            s.click("cert-confirm", 1);
            assert_eq!(s.pin(), OLD, "the step itself takes five seconds");
            s.wait(5000);
            s.type_end("01:01:01");
            s.click("cert-confirm", 1);
            assert_eq!(s.pin(), OLD, "the end of the old one");
            s.type_end("ababab");
            // Enter in the field is not the button.
            s.keys("enter");
            assert_eq!((s.pin(), s.said.borrow().len()), (OLD, 0));
            s.click("cert-confirm", 1);
            assert_eq!(s.pin(), NEW);
        }
    }

    /// Typing meant for the remote computer: nothing happens. Tab, a pause and one press do.
    #[gpui::test]
    fn no_key_replaces_by_itself(cx: &mut TestAppContext) {
        let mut s = setup(cx, false, &[]);
        for _ in 0..20 {
            s.keys("enter space y enter");
            s.wait(200);
        }
        assert!(!s.shows("cert-confirm") && s.said.borrow().is_empty());
        // Each key after a pause, as someone who reads.
        let slowly = |s: &mut Setup, keys: &[&'static str]| {
            for key in keys {
                s.wait(600);
                s.keys(key);
            }
        };
        slowly(&mut s, &["tab", "tab", "enter"]);
        assert!(s.shows("cert-confirm"));
        s.wait(6000);
        // Enter ticks nothing, Space does.
        slowly(&mut s, &["tab", "enter", "tab", "tab", "enter"]);
        assert_eq!(s.pin(), OLD);
        slowly(&mut s, &["tab", "space", "tab", "tab", "enter"]);
        assert_eq!(s.pin(), NEW);
        assert_eq!(*s.said.borrow(), ["replaced"]);
    }

    #[gpui::test]
    fn escape_goes_back_one_step(cx: &mut TestAppContext) {
        let mut s = setup(cx, false, &[]);
        s.wait(600);
        s.click("cert-replace", 1);
        s.wait(600);
        s.keys("escape");
        assert!(!s.shows("cert-confirm") && s.said.borrow().is_empty());
        s.wait(600);
        s.keys("escape");
        assert_eq!((s.pin(), &s.said.borrow()[..]), (OLD, &["left"][..]));
    }

    /// The tick is on, then the host becomes PROD in another tab: the end of the fingerprint is asked for.
    #[gpui::test]
    fn a_host_that_becomes_prod_meanwhile_asks_for_more(cx: &mut TestAppContext) {
        let mut s = setup(cx, false, &[]);
        s.wait(5000);
        s.click("cert-replace", 1);
        s.wait(5000);
        s.click("cert-tick", 1);
        let prod = Entry {
            kind: Kind::Rdp,
            host: HOST.into(),
            environment: Some("prod".into()),
            ..Entry::default()
        };
        s.cx.update(|_, cx| cx.set_global(HostKeyRule::new(Some(&[&prod]), false)));
        s.click("cert-confirm", 1);
        assert_eq!((s.pin(), s.said.borrow().len()), (OLD, 0));
        assert!(s.shows("cert-typed") && !s.shows("cert-tick"));
    }

    /// Another window trusted something else, or forgot the host, while this card was up.
    #[gpui::test]
    fn what_the_card_did_not_show_is_not_overwritten(cx: &mut TestAppContext) {
        let mut s = setup(cx, false, &[]);
        let mut other = PinStore::open(&s.file).expect("pins");
        let swap = other.replace_seen("rdp", HOST, 3389, CertPin(OLD), CertPin([5; 32]));
        assert_eq!(swap.unwrap(), Swap::Replaced);
        s.wait(5000);
        s.click("cert-replace", 1);
        s.wait(1100);
        s.click("cert-tick", 1);
        s.click("cert-confirm", 1);
        assert_eq!((s.pin(), s.said.borrow().len()), ([5; 32], 0));
        assert!(s.shows("cert-refused") && !s.shows("cert-confirm"));
    }
}
