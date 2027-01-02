//! What the pages of several servers have: the folder, the list of transfers, the password and who is signed in.

use crate::nettools_view::{caption, check_box, form_row};
use crate::secure_input::SecureInput;
use crate::servers_stand::{Served, chip, client_text};
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace};
use gpui::{Context, Entity, Task, div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use myxterm_net_servers::login::{Gate, Password, USER};
use myxterm_net_servers::{self as srv, Event, Inbox, Refusal, State, Transfer};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

/// A page of a server that hands out one folder.
pub(crate) trait HandsOut: Served {
    fn folder(&mut self) -> &mut Option<PathBuf>;
    fn folder_now(&self) -> &Option<PathBuf>;
    /// Keeps the open dialog.
    fn picking(&mut self, task: Task<()>);
    /// Clients may send files, and they may replace files with them.
    fn writes(&mut self) -> (&mut bool, &mut bool);
    fn writes_now(&self) -> (bool, bool);
}

fn choose<V: HandsOut>(v: &mut V, cx: &mut Context<V>) {
    let rx = crate::system_dialog::open_paths(
        gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(gpui::SharedString::new_static(tr!(
                "Choose the folder to hand out"
            ))),
        },
        cx,
    );
    let task = cx.spawn(async move |this, cx| {
        let Ok(Ok(Some(paths))) = rx.await else {
            return;
        };
        let _ = this.update(cx, |v, cx| {
            *v.folder() = paths.into_iter().next();
            v.stand_mut().error = None;
            cx.notify();
        });
    });
    v.picking(task);
}

pub(crate) fn folder_row<V: HandsOut>(v: &V, cx: &mut Context<V>) -> gpui::Div {
    let folder = v.folder_now();
    form_row(
        tr!(ctx = "network tools form", "Folder"),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(if folder.is_some() {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(match folder {
                        Some(f) => f.display().to_string(),
                        None => tr!("no folder yet").to_string(),
                    }),
            )
            .child(
                Workspace::button(
                    "srv-folder",
                    "folder",
                    tr!(ctx = "network tools", "Choose\u{2026}"),
                    false,
                )
                .on_click(cx.listener(|v, _, _, cx| choose(v, cx))),
            )
            .into_any_element(),
    )
}

/// The folder while it runs, and what clients may do in it.
pub(crate) fn folder_shown<V: HandsOut>(v: &V) -> gpui::Div {
    let folder = v.folder_now().as_ref().map(|f| f.display().to_string());
    let may = match v.writes_now() {
        (false, _) => tr!("Devices can only read."),
        (true, false) => tr!("Devices can read and send new files."),
        (true, true) => tr!("Devices can read, send files and replace files."),
    };
    form_row(
        tr!(ctx = "network tools form", "Folder"),
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .child(folder.unwrap_or_default()),
            )
            .child(caption(may))
            .when(v.writes_now().0, |d| d.child(caption(upload_limit())))
            .into_any_element(),
    )
}

pub(crate) fn uploads_row<V: HandsOut>(
    v: &V,
    label: &'static str,
    cx: &mut Context<V>,
) -> gpui::Div {
    let (uploads, overwrite) = v.writes_now();
    let first = check_box("srv-uploads", uploads, label).on_click(cx.listener(|v, _, _, cx| {
        let (uploads, overwrite) = v.writes();
        (*uploads, *overwrite) = (!*uploads, false);
        cx.notify();
    }));
    let mut up = div().flex().flex_col().gap_1().child(first);
    if uploads {
        let replace = check_box(
            "srv-overwrite",
            overwrite,
            tr!("They may replace files that are there"),
        );
        up = up
            .child(replace.on_click(cx.listener(|v, _, _, cx| {
                let (_, overwrite) = v.writes();
                *overwrite = !*overwrite;
                cx.notify();
            })))
            .child(caption(upload_limit()));
    }
    form_row("", up.into_any_element())
}

fn upload_limit() -> String {
    tr!(
        "At most {files} received files and {size} until you stop the servers.",
        files = srv::MAX_FILES,
        size = crate::file_list::human_size(srv::MAX_BYTES)
    )
}

/// The transfers of a run, the newest first.
#[derive(Default)]
pub(crate) struct Log {
    pub transfers: VecDeque<Transfer>,
    pub quiet: u64,
}

impl Log {
    pub fn news(&mut self, e: Event) {
        match e {
            Event::Transfer(t) => match self.transfers.iter_mut().find(|o| o.id == t.id) {
                Some(old) => *old = t,
                None => {
                    self.transfers.push_front(t);
                    self.transfers.truncate(Inbox::SHOWN);
                }
            },
            Event::Quiet(n) => self.quiet += n,
            _ => {}
        }
    }

    /// Transfers going on.
    pub fn busy(&self) -> usize {
        let on = |t: &&Transfer| t.state == State::Running;
        self.transfers.iter().filter(on).count()
    }

    pub fn is_empty(&self) -> bool {
        self.transfers.is_empty()
    }

    pub fn rows(&self) -> gpui::Div {
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .bg(c(color::SURFACE))
            .px_3()
            .py_2()
            .gap(px(2.0))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY));
        if self.transfers.is_empty() {
            list = list.child(
                div()
                    .font_family(theme::UI_FONT)
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("No device has asked for a file yet. If one can't get through, look at this computer's firewall.")),
            );
        }
        for t in &self.transfers {
            let (col, words) = state_words(t);
            let cell = |w: f32, text: String, col: u32| {
                div()
                    .w(px(w))
                    .max_w_full()
                    .flex_none()
                    .truncate()
                    .text_color(c(col))
                    .child(text)
            };
            list = list.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .min_h(px(18.0))
                    .child(cell(
                        66.0,
                        // An arrow alone would say nothing to a screen reader; the words follow in the last column.
                        format!(
                            "{} {}",
                            if t.upload { "\u{2191}" } else { "\u{2193}" },
                            t.kind.name()
                        ),
                        color::TEXT_TERTIARY,
                    ))
                    .child(cell(130.0, client_text(t.client), color::TEXT))
                    .child(cell(230.0, t.name.clone(), color::TEXT))
                    .child(div().min_w_0().max_w_full().text_color(c(col)).child(words)),
            );
        }
        list.when(self.quiet > 0, |d| {
            d.child(
                div()
                    .font_family(theme::UI_FONT)
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(trn!(
                        n = self.quiet,
                        one = "{n} more refused request isn't listed.",
                        other = "{n} more refused requests aren't listed."
                    )),
            )
        })
    }
}

pub(crate) fn state_words(t: &Transfer) -> (u32, String) {
    let size = |n: u64| crate::file_list::human_size(n);
    match &t.state {
        State::Running => (
            color::ACCENT,
            match t.total.filter(|n| *n > 0) {
                Some(all) => tr!(
                    "{percent} % of {size}",
                    percent = (u128::from(t.done) * 100 / u128::from(all)).min(100),
                    size = size(all)
                ),
                None => size(t.done),
            },
        ),
        State::Done if t.upload => (color::OK, tr!("received, {size}", size = size(t.done))),
        State::Done => (color::OK, tr!("sent, {size}", size = size(t.done))),
        State::Failed(why) => (
            match why {
                Refusal::Stopped | Refusal::Client(_) => color::TEXT_SECONDARY,
                _ => color::WARN,
            },
            refusal(why),
        ),
    }
}

fn refusal(why: &Refusal) -> String {
    match why {
        Refusal::NotFound => tr!("there is no such file").into(),
        Refusal::BadName => tr!("a name that isn't handed out").into(),
        Refusal::Denied => tr!("not a file that can be handed out").into(),
        Refusal::Outside => tr!("no answer given: not among the allowed clients").into(),
        Refusal::Busy => tr!("too many transfers at once").into(),
        Refusal::ReadOnly => tr!("sending files here is switched off").into(),
        Refusal::Exists => tr!("a file with this name is there already").into(),
        Refusal::TooBig => tr!("too big").into(),
        Refusal::Full => tr!("not enough room on this disk").into(),
        Refusal::Limit => tr!("the limit for received files is reached").into(),
        Refusal::PasswordTaken => tr!("signed in with the password of another computer: make a new one").into(),
        Refusal::NoShell => tr!("the shell couldn't be started").into(),
        Refusal::NoAnswer => tr!("the device stopped answering").into(),
        Refusal::NoRoute if cfg!(target_os = "macos") => tr!("macOS didn't let the answer out. Allow MyXterm in System Settings > Privacy & Security > Local Network.").into(),
        Refusal::NoRoute => tr!("the answer couldn't be sent: no route, or a firewall").into(),
        Refusal::Client(said) if said.is_empty() => tr!("ended by the device").into(),
        Refusal::Client(said) => tr!("ended by the device: {text}", text = said),
        Refusal::Protocol => tr!("not a request this server knows").into(),
        Refusal::TooLong => tr!("it took too long").into(),
        Refusal::Gap => tr!("the parts of the file came in an order that can't be stored").into(),
        Refusal::Disk => tr!("the file couldn't be read or written").into(),
        Refusal::Stopped => tr!(ctx = "network tools status", "Stopped").into(),
    }
}

/// The password of a server that has a sign-in: a new one for each run, or one that a person typed. It is never saved.
pub(crate) struct Access {
    /// The person's own one.
    own: bool,
    typed: Entity<SecureInput>,
    gate: Option<Arc<Gate>>,
    /// It is on the page. Once hidden it never comes back: there is only a new one.
    shown: bool,
    /// The button was pressed, and whether that worked.
    copied: Option<bool>,
    /// The person's own one is short, and that is what they want.
    weak: bool,
}

/// Who may use the password of a run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Whose {
    Anybody,
    /// Others can read it on the way ([`Gate::first_only`]).
    TheFirst,
    /// It opens this computer, too ([`Gate::careful`]).
    TheFirstToAShell,
    /// The same, but nobody on the way can read it.
    AnybodyToAShell,
}

/// A page of a server that has a sign-in.
pub(crate) trait Guarded: Served {
    fn access(&self) -> &Access;
    fn access_mut(&mut self) -> &mut Access;
    /// Who signs in gets a shell.
    fn opens_a_shell(&self) -> bool;
}

impl Access {
    pub fn new<V: 'static>(cx: &mut Context<V>) -> Access {
        Access {
            own: false,
            typed: cx.new(|cx| {
                SecureInput::new(tr!(ctx = "password field", "Password for this server"), cx)
            }),
            gate: None,
            shown: false,
            copied: None,
            weak: false,
        }
    }

    /// For a new run.
    pub fn open(&mut self, whose: Whose, cx: &gpui::App) -> Result<Arc<Gate>, String> {
        if self.short(cx) && !self.weak {
            return Err(tr!(
                safety,
                "This password is short. Take 12 characters or more, or tick \u{201c}Use it anyway\u{201d}."
            )
            .into());
        }
        let password = match self.own {
            true => Password::typed(self.typed.read(cx).copy_zeroizing())
                .ok_or_else(|| tr!("Type a password first: a server never starts without one."))?,
            false => Password::made().map_err(|e| e.to_string())?,
        };
        let gate = match whose {
            Whose::Anybody | Whose::AnybodyToAShell => Gate::new(password),
            Whose::TheFirst | Whose::TheFirstToAShell => Gate::first_only(password),
        };
        let shell = matches!(whose, Whose::TheFirstToAShell | Whose::AnybodyToAShell);
        // A made one can't be guessed. One that a person thought of can, by many together (code review R1, C-S3).
        let gate = Arc::new(match shell || self.own {
            true => gate.careful(),
            false => gate,
        });
        self.gate = Some(Arc::clone(&gate));
        (self.shown, self.copied) = (!self.own, None);
        Ok(gate)
    }

    /// The run is over: nothing of its password stays.
    pub fn close(&mut self, cx: &mut gpui::App) {
        self.gate = None;
        self.weak = false;
        self.conceal();
        crate::secret_copy::take_back(cx);
    }

    /// Takes the password from the page.
    pub fn conceal(&mut self) {
        (self.shown, self.copied) = (false, None);
    }

    /// The person's own password is so short that it can be guessed.
    pub fn short(&self, cx: &gpui::App) -> bool {
        self.typed_length(cx).is_some_and(|n| n < 12)
    }

    fn typed_length(&self, cx: &gpui::App) -> Option<usize> {
        let typed = self.typed.read(cx);
        (self.own && !typed.is_empty()).then(|| typed.copy_zeroizing().chars().count())
    }

    #[cfg(test)]
    pub fn choose_own_for_test(&mut self, text: &str, cx: &mut gpui::App) {
        self.own = true;
        self.typed.update(cx, |t, cx| t.set_for_test(text, cx));
    }

    #[cfg(test)]
    pub fn want_it_short_for_test(&mut self) {
        self.weak = true;
    }

    #[cfg(test)]
    pub fn shown(&self) -> Option<String> {
        let gate = self.gate.as_ref().filter(|_| self.shown)?;
        Some(gate.password().show().to_string())
    }
}

/// Beside "Use it anyway". The person decides (the owner's word, against the reviewer's: code review R2, S1).
fn short_words(opens_all: bool) -> &'static str {
    match opens_all {
        true => tr!(
            safety,
            "Whoever guesses this password gets your account on this computer, and one as short as this is guessed soon. Take 12 characters or more."
        ),
        false => tr!(
            safety,
            "This password is short and can be guessed. Take 12 characters or more."
        ),
    }
}

pub(crate) fn access_form<V: Guarded>(v: &V, cx: &mut Context<V>) -> gpui::Div {
    let a = v.access();
    let mut choice = div().flex().flex_wrap().items_center().gap_2();
    for (i, (own, label)) in [
        (false, tr!("A new one at each start")),
        (true, tr!("My own")),
    ]
    .into_iter()
    .enumerate()
    {
        choice = choice.child(chip(("srv-password", i), a.own == own, label).on_click(
            cx.listener(move |v, _, _, cx| {
                (v.access_mut().own, v.access_mut().weak) = (own, false);
                v.stand_mut().error = None;
                cx.notify();
            }),
        ));
    }
    form_row(
        tr!(ctx = "network tools form", "Password"),
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(choice)
            .when(a.own, |d| {
                d.child(div().max_w(px(260.0)).child(a.typed.clone()))
                    .child(caption(tr!(
                        "Never one that opens anything else. It isn't saved."
                    )))
            })
            .when(a.short(cx), |d| {
                d.child(
                    div()
                        .debug_selector(|| "srv-short".into())
                        .text_color(c(color::WARN))
                        .child(short_words(
                            v.opens_a_shell() && a.typed_length(cx).is_some_and(|n| n < 8),
                        )),
                )
                .child(
                    check_box("srv-weak", a.weak, tr!(safety, "Use it anyway"))
                        .debug_selector(|| "srv-weak".into())
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.access_mut().weak ^= true;
                            v.stand_mut().error = None;
                            cx.notify();
                        })),
                )
            })
            .into_any_element(),
    )
}

/// The user name and the password while it runs.
pub(crate) fn access_rows<V: Guarded>(v: &V, cx: &mut Context<V>) -> [gpui::Div; 2] {
    let a = v.access();
    let user = form_row(
        tr!(ctx = "network tools form", "User name"),
        div()
            .font_family(theme::MONO_FONT)
            .child(USER)
            .into_any_element(),
    );
    let gate = a.gate.as_ref().filter(|_| a.shown);
    if gate.is_some() {
        crate::share_lock::secret();
    }
    let row = div().flex().flex_wrap().items_center().gap_2();
    let row = match gate {
        Some(g) => row
            .child(
                div()
                    .debug_selector(|| "srv-secret".into())
                    .font_family(theme::MONO_FONT)
                    .child(g.password().show().to_string()),
            )
            .child(
                Workspace::button(
                    "srv-secret-copy",
                    if a.copied == Some(true) {
                        "check"
                    } else {
                        "copy"
                    },
                    if a.copied == Some(true) {
                        tr!(ctx = "network tools", "Copied")
                    } else {
                        tr!(ctx = "network tools", "Copy")
                    },
                    false,
                )
                .debug_selector(|| "srv-secret-copy".into())
                .on_click(cx.listener(|v, _, _, cx| {
                    if let Some(g) = &v.access().gate {
                        let password = g.password();
                        let done = crate::secret_copy::copy(password.show(), cx);
                        v.access_mut().copied = Some(done);
                        cx.notify();
                    }
                })),
            )
            .child(
                Workspace::button(
                    "srv-secret-hide",
                    "",
                    tr!(ctx = "network tools", "Hide"),
                    false,
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.access_mut().conceal();
                    cx.notify();
                })),
            )
            .children(
                a.copied
                    .map(|done| caption(crate::secret_copy::words(done))),
            ),
        None => row
            .child(div().min_w_0().text_color(c(color::TEXT_TERTIARY)).child(
                if a.own && a.gate.is_some() {
                    tr!("the one you typed")
                } else {
                    tr!("not shown any more")
                },
            ))
            .child(
                Workspace::button(
                    "srv-secret-new",
                    "",
                    tr!(ctx = "network tools", "New password"),
                    false,
                )
                .tooltip(crate::files_panel::tip(
                    tr!("Whoever signed in with the old one is disconnected."),
                    &[],
                ))
                .on_click(cx.listener(|v, _, _, cx| {
                    renew(v);
                    cx.notify();
                })),
            ),
    };
    let password = form_row(
        tr!(ctx = "network tools form", "Password"),
        row.into_any_element(),
    );
    [user, password]
}

fn renew<V: Guarded>(v: &mut V) {
    let Some(gate) = v.access().gate.clone() else {
        return;
    };
    match Password::made() {
        Ok(p) => {
            gate.renew(p);
            v.stand().disconnect(None);
            let a = v.access_mut();
            (a.shown, a.copied, a.own) = (true, None, false);
        }
        Err(e) => v.stand_mut().error = Some(e.to_string()),
    }
}

/// Who is signed in now, each with a way to end it.
pub(crate) fn guests_row<V: Guarded>(v: &V, cx: &mut Context<V>) -> gpui::Div {
    let here = v.stand().present();
    let mut list = div()
        .debug_selector(|| "srv-guests".into())
        .flex()
        .flex_col()
        .gap_1();
    if here.is_empty() {
        list = list.child(
            div()
                .text_color(c(color::TEXT_TERTIARY))
                .child(tr!("nobody")),
        );
    }
    let many = here.len() > 1;
    for g in here {
        let id = g.id;
        list = list.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .min_w(px(130.0))
                        .font_family(theme::MONO_FONT)
                        .child(client_text(g.ip)),
                )
                .child(
                    Workspace::button_kind(
                        ("srv-guest", id),
                        "",
                        tr!(ctx = "network tools", "Disconnect"),
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.stand().disconnect(Some(id));
                        cx.notify();
                    })),
                ),
        );
    }
    let list = list.when(many, |d| {
        d.child(div().child(
            Workspace::button("srv-guests-all", "", tr!("Disconnect all"), false).on_click(
                cx.listener(|v, _, _, cx| {
                    v.stand().disconnect(None);
                    cx.notify();
                }),
            ),
        ))
    });
    form_row(
        tr!(ctx = "network tools form", "Signed in"),
        list.into_any_element(),
    )
}
