//! "Sign-in for this folder…" (SESS-002): a login or the keys for every session in a folder, "become root", and the list of
//! the sessions that would use it, each with the host, port and route its password would go to. The same list alone comes
//! after a move into such a folder. Nothing is agreed to that isn't in the list and ticked; PROD is never ticked by itself.

use super::folder_login::{Logins, folder_name, leads_to, ssh_config_line};
use super::notices::{Closed, sheet_frame};
use super::*;
use crate::list_picker::{ListPicker, PickItem, PickerEvent};
use gpui::{Role, Toggled, uniform_list};
use myxterm_sessions::{BecomeRoot, FolderSignIn, Offer, Op, SignInWith, folder_says};
use std::collections::HashMap;

/// The list's row for "SSH keys / agent"; no login has this id.
const KEYS: &str = "\u{1}keys";
/// The name, and the place in two lines.
const ROW: f32 = 54.0;
const ROWS_SHOWN: usize = 5;
/// A place of more characters may need more than its two lines: the marked row's is written out under the list.
const FITS: usize = 100;

/// One session of the list, from the state its offer was made from.
struct Row {
    offer: Offer,
    name: String,
    /// Host, port, route, and what else comes with it.
    place: String,
    /// The login's list of hosts doesn't have this one: its password stays here whatever is ticked.
    outside: bool,
    /// Its own tag, or a PROD session is on the same machine or on the way: never ticked by itself.
    prod: bool,
    on: bool,
}

/// What the list is about.
#[derive(Clone)]
enum About {
    /// A folder's setting, and the sessions that would use it.
    Folder(Vec<String>),
    /// These sessions, for what their folder has already.
    These(Vec<String>),
}

pub(super) struct FolderSheet {
    ws: gpui::WeakEntity<Workspace>,
    about: About,
    value: FolderSignIn,
    /// What the folders above give: the words for "Nothing set here".
    above: (Option<String>, Option<String>),
    logins: Logins,
    /// The chosen login's record was read and has no list of hosts.
    any_host: bool,
    /// Some sessions of the list go where the ssh config says.
    ssh_config: Option<myxterm_l10n::Modal<String>>,
    rows: Vec<Row>,
    /// Sentences on the sessions that aren't in the list.
    says: Vec<String>,
    /// The login's record is being read: its host list isn't known yet.
    reading: bool,
    /// Why it couldn't be read.
    unread: Option<String>,
    error: Option<String>,
    picker: Option<(Entity<ListPicker>, Subscription)>,
    at: usize,
    focus: FocusHandle,
    login_focus: FocusHandle,
    list_focus: FocusHandle,
    scroll: gpui::UniformListScrollHandle,
}

impl gpui::EventEmitter<Closed> for FolderSheet {}

fn keys_label() -> &'static str {
    tr!("SSH keys / agent")
}

fn with_label(with: &SignInWith, logins: &Logins) -> String {
    match with {
        SignInWith::Keys => keys_label().to_owned(),
        SignInWith::Login(id) => logins.with_manager(id),
    }
}

fn root_label(root: BecomeRoot) -> &'static str {
    (root.command()).unwrap_or(tr!(ctx = "no remote command", "No"))
}

fn nothing(above: Option<&String>) -> String {
    match above {
        Some(a) => tr!("Nothing set here ({above})", above = a),
        None => tr!("Nothing set here").to_owned(),
    }
}

impl FolderSheet {
    fn new(
        ws: &Workspace,
        me: gpui::WeakEntity<Workspace>,
        about: About,
        cx: &mut Context<Self>,
    ) -> FolderSheet {
        let logins = Logins::read();
        let mut above = (None, None);
        let mut value = FolderSignIn::default();
        if let (About::Folder(path), Some(store)) = (&about, &ws.store) {
            value = store.folder_sign_in(path).cloned().unwrap_or_default();
            let parent = &path[..path.len().saturating_sub(1)];
            let (with, root) = folder_says(store.folder_sign_ins(), parent);
            let from = |p: &[String], login: String| {
                tr!(
                    ctx = "what comes from a folder further up",
                    "from \u{201c}{folder}\u{201d}: {login}",
                    folder = folder_name(p),
                    login = login
                )
            };
            above = (
                with.map(|(p, w)| from(p, with_label(w, &logins))),
                root.map(|(p, r)| from(p, root_label(*r).to_owned())),
            );
        }
        let mut sheet = FolderSheet {
            ws: me,
            about,
            value,
            above,
            logins,
            any_host: false,
            ssh_config: None,
            rows: Vec::new(),
            says: Vec::new(),
            reading: false,
            unread: None,
            error: None,
            picker: None,
            at: 0,
            focus: cx.focus_handle(),
            login_focus: cx.focus_handle(),
            list_focus: cx.focus_handle().tab_stop(true),
            scroll: gpui::UniformListScrollHandle::new(),
        };
        sheet.fill(ws, cx);
        sheet
    }

    /// The list for the value that is chosen now. A tick stays only on a session that would still get the same thing at the
    /// same place.
    fn fill(&mut self, ws: &Workspace, cx: &mut Context<Self>) {
        let Some(store) = &ws.store else { return };
        let by_id: HashMap<&str, &Entry> = (store.entries().iter())
            .map(|e| (e.id.as_str(), e))
            .collect();
        let session = |id: &str| by_id.get(id).map(|e| (*e).clone());
        self.says.clear();
        let about = self.about.clone();
        let offers = match &about {
            About::These(ids) => store.offers_of(ids.iter().map(String::as_str)),
            About::Folder(path) => {
                let p = store.preview(path, &self.value);
                let mut all = store.folder_sign_ins().to_vec();
                all.retain(|(p, _)| p != path);
                all.push((path.clone(), self.value.clone()));
                all.sort_by(|a, b| a.0.cmp(&b.0));
                // What a folder further down gives isn't this folder's to say.
                let here = |o: &Offer| {
                    by_id.get(o.id.as_str()).is_some_and(|e| {
                        let (with, root) = folder_says(&all, &e.folder);
                        (o.credential.is_some() && with.is_some_and(|(p, _)| p == path))
                            || (o.root.is_some() && root.is_some_and(|(p, _)| p == path))
                    })
                };
                if !self.value.is_empty() {
                    self.say(&p);
                }
                p.offers.into_iter().filter(here).collect()
            }
        };
        let mut was: HashMap<String, Row> = (self.rows.drain(..))
            .map(|r| (r.offer.id.clone(), r))
            .collect();
        let mut lists: HashMap<String, Option<myxterm_vault::Credential>> = HashMap::new();
        let mut unknown: Vec<String> = Vec::new();
        let prod = crate::place::ProdPlaces::of(store.entries());
        self.ssh_config = {
            let listed = || {
                offers
                    .iter()
                    .filter_map(|o| by_id.get(o.id.as_str()).copied())
            };
            let line = myxterm_l10n::modal(|| ssh_config_line(listed()).unwrap_or_default());
            (!line.text.is_empty()).then_some(line)
        };
        for offer in offers {
            let Some(e) = by_id.get(offer.id.as_str()) else {
                continue;
            };
            let mut place = leads_to(e, offer.credential.as_deref(), &session);
            let mut outside = false;
            if let Some(id) = &offer.credential {
                let record =
                    (lists.entry(id.clone())).or_insert_with(|| crate::vault_io::cached(id));
                match record {
                    Some(c) => outside = !c.allows_host(e.host.trim()),
                    None if !unknown.contains(id) => unknown.push(id.clone()),
                    None => {}
                }
                // More than one login can be in the list, and then each says which.
                if self.value.with.as_ref() != Some(&SignInWith::Login(id.clone())) {
                    place = tr!(
                        ctx = "a place and the login for it",
                        "{place}, login {login}",
                        place = place,
                        login = self.logins.with_manager(id)
                    );
                }
            }
            if let Some(command) = offer.root.and_then(BecomeRoot::command) {
                place = tr!(
                    "{session}, then {command}",
                    session = place,
                    command = command
                );
            }
            let prod = prod.leads(e, &session);
            let on = match was.remove(&offer.id) {
                Some(r) if (&r.offer, r.outside, r.prod) == (&offer, outside, prod) => r.on,
                // The same login, but the session leads elsewhere than the list said: ticked anew by the person.
                Some(Row { offer: o, .. })
                    if o != offer && (&o.credential, o.root) == (&offer.credential, offer.root) =>
                {
                    false
                }
                _ => !prod && !outside,
            };
            self.rows.push(Row {
                name: teams_words::plain(&e.name),
                offer,
                place,
                outside,
                prod,
                on,
            });
        }
        self.any_host = matches!(&self.value.with, Some(SignInWith::Login(id))
            if lists.get(id).is_some_and(|c| c.as_ref().is_some_and(|c| !restricted(&c.hosts))));
        self.at = self.at.min(self.rows.len().saturating_sub(1));
        self.read_lists(unknown, cx);
        cx.notify();
    }

    fn say(&mut self, p: &myxterm_sessions::Preview) {
        let mut add = |n: usize, text: &dyn Fn() -> String| {
            if n > 0 {
                self.says.push(text());
            }
        };
        add(p.given, &|| {
            trn!(
                n = p.given,
                one = "{n} session signs in with what its folder has already.",
                other = "{n} sessions sign in with what their folder has already."
            )
        });
        add(p.own, &|| {
            trn!(
                n = p.own,
                one = "{n} session has its own sign-in and keeps it.",
                other = "{n} sessions have their own sign-in and keep it."
            )
        });
        add(p.gateway, &|| {
            trn!(
                n = p.gateway,
                one = "{n} remote desktop gives its password to its gateway as well, so it takes no login from a folder.",
                other = "{n} remote desktops give their password to their gateway as well, so they take no login from a folder."
            )
        });
        add(p.team, &|| {
            trn!(
                n = p.team,
                one = "{n} session waits for your answer to its team's question first.",
                other = "{n} sessions wait for your answer to their team's question first."
            )
        });
    }

    /// The host lists of logins that no job has read in this run. The system's keychain may be slow: never on this thread.
    fn read_lists(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        if ids.is_empty() || self.reading || self.unread.is_some() {
            return;
        }
        self.reading = true;
        let read = crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&ids));
        cx.spawn(async move |this, cx| {
            let done = read.await;
            let _ = this.update(cx, |s, cx| {
                s.reading = false;
                s.unread = match done {
                    Ok(Ok(())) => None,
                    Ok(Err(why)) => Some(why),
                    Err(_) => Some(crate::vault_io::lost().to_owned()),
                };
                s.again(cx);
            });
        })
        .detach();
    }

    fn again(&mut self, cx: &mut Context<Self>) {
        if let Some(ws) = self.ws.upgrade() {
            let me = cx.entity();
            // The workspace may be the one that is calling.
            cx.defer(move |cx| {
                ws.update(cx, |ws, cx| me.update(cx, |s, cx| s.fill(ws, cx)));
            });
        }
        cx.notify();
    }

    fn set(&mut self, value: FolderSignIn, cx: &mut Context<Self>) {
        if self.value != value {
            self.value = value;
            self.error = None;
            self.unread = None;
            self.at = 0;
            self.again(cx);
        }
    }

    fn login_label(&self) -> String {
        match &self.value.with {
            None => nothing(self.above.0.as_ref()),
            Some(w) => with_label(w, &self.logins),
        }
    }

    fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            return self.close_picker(window, cx);
        }
        let row = |id: &str, label: &str, icon: Option<&'static str>| PickItem {
            id: id.to_owned().into(),
            label: label.to_owned().into(),
            detail: None,
            swatch: None,
            font: None,
            icon: icon.map(Into::into),
            words: None,
        };
        let mut items = vec![
            row("", &nothing(self.above.0.as_ref()), None),
            row(KEYS, keys_label(), None),
        ];
        items.extend((self.logins.passwords().iter()).map(|(id, l)| row(id, l, Some("key"))));
        let now = match &self.value.with {
            None => String::new(),
            Some(SignInWith::Keys) => KEYS.to_owned(),
            Some(SignInWith::Login(id)) => id.clone(),
        };
        let name = tr!(ctx = "list name", "Login");
        let list = cx.new(|cx| ListPicker::new(name, items, now.into(), true, cx).wide(420.0));
        let sub = cx.subscribe_in(&list, window, |s, _, ev: &PickerEvent, window, cx| {
            s.close_picker(window, cx);
            if let PickerEvent::Picked(id) = ev {
                let with = match id.as_ref() {
                    "" => None,
                    KEYS => Some(SignInWith::Keys),
                    id => Some(SignInWith::Login(id.to_owned())),
                };
                let root = s.value.root;
                s.set(FolderSignIn { with, root }, cx);
            }
        });
        window.focus(&list.read(cx).focus_handle(cx), cx);
        self.picker = Some((list, sub));
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            window.focus(&self.login_focus, cx);
            cx.notify();
        }
    }

    fn ticked(&self) -> usize {
        self.rows.iter().filter(|r| r.on).count()
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(r) = self.rows.get_mut(i).filter(|r| !r.outside) {
            r.on = !r.on;
        }
        self.at = i;
        cx.notify();
    }

    /// All that may be ticked at once: a PROD session only by itself.
    fn tick_all(&mut self, cx: &mut Context<Self>) {
        let on = !self.all_ticked();
        for r in self.rows.iter_mut().filter(|r| !r.outside) {
            r.on = on && !r.prod;
        }
        cx.notify();
    }

    fn all_ticked(&self) -> bool {
        (self.rows.iter()).all(|r| r.on || r.outside || r.prod)
    }

    fn list_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let last = self.rows.len().saturating_sub(1);
        let to = match ev.keystroke.key.as_str() {
            _ if ev.keystroke.modifiers.modified() => return false,
            "up" => self.at.saturating_sub(1),
            "down" => (self.at + 1).min(last),
            "pageup" => self.at.saturating_sub(ROWS_SHOWN),
            "pagedown" => (self.at + ROWS_SHOWN).min(last),
            "home" => 0,
            "end" => last,
            "space" => {
                if !ev.is_held {
                    self.toggle(self.at, cx);
                }
                return true;
            }
            _ => return false,
        };
        self.at = to;
        self.scroll
            .scroll_to_item(to, gpui::ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    /// Writes the setting, with the agreement for what is ticked when `with_use`, as one step that Undo takes back.
    fn save(&mut self, with_use: bool, cx: &mut Context<Self>) {
        let offers: Vec<Offer> = (self.rows.iter())
            .filter(|r| with_use && r.on)
            .map(|r| r.offer.clone())
            .collect();
        if with_use && self.reading {
            return;
        }
        let n = offers.len();
        let prod = offers.iter().any(|o| o.prod);
        let mut ops = Vec::new();
        let mut done = trn!(
            n = n,
            one = "{n} session signs in with its folder's login.",
            other = "{n} sessions sign in with their folder's login."
        );
        if let About::Folder(path) = &self.about {
            ops.push(Op::SetFolderSignIn {
                path: path.clone(),
                sign_in: Some(self.value.clone()).filter(|v| !v.is_empty()),
            });
            done = tr!(
                "Saved the sign-in for the folder \u{201c}{folder}\u{201d}.",
                folder = folder_name(path)
            );
        }
        if n > 0 {
            ops.push(Op::Agree { offers, prod });
        }
        let Some(ws) = self.ws.upgrade() else { return };
        let me = cx.entity();
        cx.defer(move |cx| {
            ws.update(cx, |ws, cx| {
                let saved = ws.tree_apply(Op::Batch(ops), done, cx);
                me.update(cx, |s, cx| match saved {
                    Ok(_) => cx.emit(Closed),
                    Err(why) => {
                        s.error = Some(tr!("Nothing was saved: {why}", why = why));
                        s.fill(ws, cx);
                    }
                });
            });
        });
    }

    fn chip(
        id: &'static str,
        label: String,
        on: bool,
        cx: &mut Context<Self>,
        root: Option<BecomeRoot>,
    ) -> impl IntoElement + use<> {
        focusable_flat(div().id(id))
            .debug_selector(move || id.into())
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_selected(on)
            .h(px(24.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .border_1()
            .map(|d| match on {
                true => d
                    .bg(c(color::SELECTED))
                    .border_color(c(color::ACCENT))
                    .text_color(c(color::TEXT)),
                false => d
                    .border_color(c(color::BORDER))
                    .text_color(c(color::TEXT_SECONDARY))
                    .hover(|s| s.text_color(c(color::TEXT))),
            })
            .child(label)
            .on_click(cx.listener(move |s, _, _, cx| {
                let with = s.value.with.clone();
                s.set(FolderSignIn { with, root }, cx);
            }))
    }

    fn login_button(&self, cx: &mut Context<Self>) -> gpui::Div {
        let open = self.picker.as_ref().map(|(l, _)| l.clone());
        let label = self.login_label();
        let button = focusable(div().id("folder-login"))
            .debug_selector(|| "folder-login".into())
            .track_focus(&self.login_focus)
            .role(Role::Button)
            .aria_label(tr!("Sign in with: {login}", login = label))
            .h(px(28.0))
            .w(px(340.0))
            .max_w_full()
            .px(px(10.0))
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::CONTROL_BORDER))
            .text_color(c(color::TEXT))
            .cursor_pointer()
            .on_click(cx.listener(|s, _, window, cx| s.toggle_picker(window, cx)))
            .child(icon("key", 14.0, color::TEXT_SECONDARY))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(icon("chevron-down", 14.0, color::TEXT_SECONDARY));
        div().relative().child(button).when_some(open, |d, list| {
            d.child(
                div().absolute().top_full().left_0().child(
                    gpui::deferred(
                        gpui::anchored()
                            .snap_to_window_with_margin(px(8.0))
                            .child(div().occlude().pt(px(4.0)).child(list)),
                    )
                    .with_priority(4),
                ),
            )
        })
    }

    fn settings(&self, cx: &mut Context<Self>) -> gpui::Div {
        let name = |text: &'static str| {
            div()
                .w(px(170.0))
                .flex_none()
                .text_color(c(color::TEXT_SECONDARY))
                .child(text)
        };
        let line = || div().flex().flex_wrap().items_center().gap_2();
        let mut chips = line().child(Self::chip(
            "folder-root-nothing",
            nothing(self.above.1.as_ref()),
            self.value.root.is_none(),
            cx,
            None,
        ));
        for (id, root) in [
            ("folder-root-no", BecomeRoot::No),
            ("folder-root-su", BecomeRoot::Su),
            ("folder-root-sudo", BecomeRoot::Sudo),
        ] {
            let on = self.value.root == Some(root);
            chips = chips.child(Self::chip(
                id,
                root_label(root).to_owned(),
                on,
                cx,
                Some(root),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                line()
                    .child(name(tr!("Sign in with")))
                    .child(self.login_button(cx)),
            )
            .child(
                line()
                    .child(name(tr!("Become root after sign-in")))
                    .child(chips),
            )
    }

    fn row(&self, i: usize, focused: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let r = &self.rows[i];
        let what = format!("{}, {}", r.name, r.place); // l10n: not-ui a name and its place
        let tick = div()
            .size(px(14.0))
            .flex_none()
            .rounded(px(3.0))
            .border_1()
            .border_color(c(color::CONTROL_BORDER))
            .flex()
            .items_center()
            .justify_center()
            .when(r.outside, |d| d.opacity(0.4))
            .when(r.on, |d| {
                d.bg(c(color::ACCENT))
                    .child(icon("check", 10.0, color::ON_ACCENT))
            });
        div()
            .id(("folder-row", i))
            .debug_selector(move || format!("folder-row-{i}"))
            .role(Role::CheckBox)
            .aria_label(what.clone())
            .aria_toggled(if r.on { Toggled::True } else { Toggled::False })
            .h(px(ROW))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .when(focused && self.at == i, |d| {
                d.shadow(theme::focus_ring_inside())
            })
            .when(!r.outside, |d| {
                d.cursor_pointer().hover(|s| s.bg(c(color::HOVER)))
            })
            .on_click(cx.listener(move |s, _, _, cx| s.toggle(i, cx)))
            // The end of a long way is what says whose host it is.
            .tooltip(crate::files_panel::tip(what, &[]))
            .child(tick)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_color(c(color::TEXT))
                            .child(r.name.clone()),
                    )
                    .child(
                        div()
                            .line_clamp(2)
                            .text_size(px(size::UI_SECONDARY))
                            .line_height(px(15.0))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(r.place.clone()),
                    ),
            )
            .when(r.prod, |d| {
                d.child(plate(tr!("PROD").to_owned(), color::PROD, true))
            })
            .when(r.outside, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(tr!("not in the login's host list")),
                )
            })
            .into_any_element()
    }

    fn list(&self, cx: &mut Context<Self>) -> gpui::Div {
        let n = self.rows.len();
        div()
            .debug_selector(|| "folder-list".into())
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|s, ev: &KeyDownEvent, _, cx| {
                if s.list_key(ev, cx) {
                    cx.stop_propagation();
                }
            }))
            .rounded(px(size::R_MD))
            .bg(c(color::APP))
            .child(crate::page_scroll::tracked_rows(
                "folder-list-bar",
                div().w_full().flex_none().flex().flex_col(),
                &self.scroll,
                uniform_list(
                    "folder-list",
                    n,
                    cx.processor(|s: &mut Self, range: std::ops::Range<usize>, window, cx| {
                        let focused = s.list_focus.is_focused(window);
                        range.map(|i| s.row(i, focused, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .h(px(ROW * n.min(ROWS_SHOWN) as f32))
                .when(n > ROWS_SHOWN, |d| d.pr(px(crate::page_scroll::ROOM))),
            ))
    }

    /// What the list is, and what isn't ticked in it.
    fn heads(&self) -> Vec<String> {
        let mut out = Vec::new();
        let prod = (self.rows.iter())
            .filter(|r| r.prod && !r.on && !r.outside)
            .count();
        if prod > 0 {
            out.push(trn!(
                n = prod,
                one = "{n} is PROD, or leads to a PROD session's host: tick it to include it.",
                other =
                    "{n} are PROD, or lead to a PROD session's host: tick them to include them."
            ));
        }
        let outside = self.rows.iter().filter(|r| r.outside).count();
        if outside > 0 {
            out.push(trn!(
                n = outside,
                one = "{n} isn't in the login's host list, so it asks for the password.",
                other = "{n} aren't in the login's host list, so they ask for the password."
            ));
        }
        if self.any_host && !self.rows.is_empty() {
            out.push(
                tr!("This login has no host list, so only what you allow here keeps its password from a host. You can give it one on the Credentials page.")
                    .to_owned(),
            );
        }
        out
    }

    /// What the tick means, and that the list may not be the last word: with the original of a translation that nobody has
    /// reviewed yet.
    fn first(&self) -> Vec<myxterm_l10n::Modal<String>> {
        let n = self.rows.len();
        if n == 0 {
            return Vec::new();
        }
        let first = myxterm_l10n::modal(|| {
            trn!(
                safety,
                n = n,
                one = "{n} session would use it. Its password goes only to the host in the list, and only when you allow it here or when you connect.",
                other = "{n} sessions would use it. The password goes only to the hosts in the list, and only when you allow it here or when you connect."
            )
        });
        std::iter::once(first)
            .chain(self.ssh_config.clone())
            .collect()
    }

    /// The whole of the marked row, when it may not fit there.
    fn written_out(&self) -> Option<String> {
        let r = self.rows.get(self.at)?;
        (r.place.chars().count() > FITS).then(|| {
            tr!(
                "{session}: {place}",
                session = r.name.clone(),
                place = r.place.clone()
            )
        })
    }
}

/// Whether a login's list of hosts leaves any host out.
fn restricted(hosts: &[String]) -> bool {
    crate::ssh_tab::restricts_hosts(hosts)
}

impl Render for FolderSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line = |text: String, col: u32| div().text_color(c(col)).child(text);
        let folder = matches!(self.about, About::Folder(_));
        let title = if folder {
            tr!("Sign-in for this folder")
        } else {
            tr!("Use the folder's login")
        };
        let ticked = self.ticked();
        let n = self.rows.len();
        let mut buttons = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .child(
                Workspace::button(
                    "folder-cancel",
                    "",
                    tr!(button, ctx = "folder's login", "Cancel"),
                    false,
                )
                .debug_selector(|| "folder-cancel".into())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
            );
        if folder {
            let label = if n > 0 {
                tr!(button, ctx = "folder's login", "Save without using it yet")
            } else {
                tr!(button, ctx = "folder's login", "Save")
            };
            let kind = match n {
                0 => ButtonKind::Primary,
                _ => ButtonKind::Secondary,
            };
            buttons = buttons.child(
                Workspace::button_kind("folder-save", "", label, kind)
                    .debug_selector(|| "folder-save".into())
                    .on_click(cx.listener(|s, _, _, cx| s.save(false, cx))),
            );
        }
        if n > 0 {
            let label = trn!(
                ctx = "folder's login",
                n = ticked,
                one = "Use for {n} session",
                other = "Use for {n} sessions"
            );
            let off = ticked == 0 || self.reading;
            buttons = buttons.child(
                Workspace::button_kind("folder-use-all", "", label, ButtonKind::Primary)
                    .debug_selector(|| "folder-use-all".into())
                    .when(off, |d| d.opacity(0.5))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !off {
                            s.save(true, cx)
                        }
                    })),
            );
        }
        let all = self.rows.iter().filter(|r| !r.prod && !r.outside).count();
        let all = (all > 1).then(|| {
            let label = if self.all_ticked() {
                tr!(ctx = "sessions in a list", "Untick all")
            } else {
                tr!(ctx = "sessions in a list", "Tick all but PROD")
            };
            div().flex().child(
                Workspace::button("folder-tick-all", "", label, false)
                    .debug_selector(|| "folder-tick-all".into())
                    .h(px(24.0))
                    .on_click(cx.listener(|s, _, _, cx| s.tick_all(cx))),
            )
        });
        let path = match &self.about {
            About::Folder(p) => Some(folder_name(p)),
            About::These(_) => None,
        };
        sheet_frame("folder-sign-in", title, &self.focus, 640.0)
            .on_key_down(cx.listener(|s, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" && s.picker.is_none() {
                    cx.emit(Closed);
                    cx.stop_propagation();
                }
            }))
            .children(path.map(|p| line(p, color::TEXT)))
            .children(folder.then(|| {
                line(
                    tr!("Every session in this folder and its subfolders that has no sign-in of its own uses this. Change it here once and it changes for all of them.").to_owned(),
                    color::TEXT_SECONDARY,
                )
            }))
            .children(folder.then(|| self.settings(cx)))
            .children(self.first().into_iter().map(|m| {
                line(m.text, color::TEXT)
                    .children(m.original.map(|o| lang::original_block(None, vec![o])))
            }))
            .children(self.heads().into_iter().map(|t| line(t, color::TEXT)))
            .children(all)
            .children((n > 0).then(|| self.list(cx)))
            .children(self.written_out().map(|t| {
                line(t, color::TEXT)
                    .debug_selector(|| "folder-whole".into())
                    .text_size(px(size::UI_SECONDARY))
            }))
            .children(self.says.iter().map(|t| line(t.clone(), color::TEXT_SECONDARY)))
            .children(self.reading.then(|| {
                line(
                    tr!("Reading which hosts the login is for\u{2026}").to_owned(),
                    color::TEXT_SECONDARY,
                )
            }))
            .children(self.unread.iter().map(|why| {
                line(
                    tr!(
                        "MyXterm couldn't read which hosts the login is for ({why}). It is looked at again before the password is sent anywhere.",
                        why = why
                    ),
                    color::WARN,
                )
            }))
            .children(self.error.iter().map(|e| {
                line(e.clone(), color::ERROR).debug_selector(|| "folder-error".into())
            }))
            .footer(buttons)
            .finish()
    }
}

impl Workspace {
    /// The saved logins changed: an open sheet shows their names and host lists as they are now.
    pub(super) fn folder_sheet_again(&self, cx: &mut Context<Self>) {
        let sheet =
            (self.sheet.as_ref()).and_then(|s| s.view.clone().downcast::<FolderSheet>().ok());
        if let Some(sheet) = sheet {
            sheet.update(cx, |s, cx| {
                s.logins = Logins::read();
                s.unread = None;
                s.fill(self, cx);
            });
        }
    }

    /// The folder menu's "Sign-in for this folder…".
    pub(super) fn open_folder_sheet(
        &mut self,
        path: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.store.is_none() || path.is_empty() {
            return;
        }
        let me = cx.weak_entity();
        let about = About::Folder(path.to_vec());
        let sheet = cx.new(|cx| FolderSheet::new(self, me, about, cx));
        let focus = sheet.read(cx).login_focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }

    /// The list alone, for sessions that came into a folder with a sign-in.
    pub(super) fn open_these_sheet(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.weak_entity();
        let sheet = cx.new(|cx| FolderSheet::new(self, me, About::These(ids), cx));
        if sheet.read(cx).rows.is_empty() {
            return self.push_toast(
                tr!("There is nothing to allow any more for these sessions.").to_owned(),
                cx,
            );
        }
        let focus = sheet.read(cx).list_focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }
}

#[cfg(test)]
impl FolderSheet {
    pub(super) fn choose(&mut self, value: FolderSignIn, cx: &mut Context<Self>) {
        self.set(value, cx);
    }

    /// (name, place, ticked, outside) of each row.
    pub(super) fn shown(&self) -> Vec<(String, String, bool, bool)> {
        (self.rows.iter())
            .map(|r| (r.name.clone(), r.place.clone(), r.on, r.outside))
            .collect()
    }

    pub(super) fn sentences(&self) -> Vec<String> {
        let mut out: Vec<String> = self.first().into_iter().map(|m| m.text).collect();
        out.extend(self.heads());
        out.extend(self.says.iter().cloned());
        out.extend(self.error.clone());
        out
    }
}
