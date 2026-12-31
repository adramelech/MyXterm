//! Network tools > Packet capture (TOOL-102): records what goes over a network card into a pcap file, on this computer or on
//! a host over its SSH tab. The engine is `myxterm_nettools::capture`; this is its page.
//!
//! It starts only with its button and after a file was chosen. On a PROD host the button is pressed twice.

use crate::assets::icon;
use crate::keys_view::{DeployTarget, TargetSource};
use crate::nettools_serve::chip;
use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::Workspace;
use futures::StreamExt;
use gpui::{Context, Entity, FontWeight, Task, Window, div, prelude::*, px};
use myxterm_files::Channels as _;
use myxterm_l10n::tr;
use myxterm_nettools::{
    Event, Outcome, Run,
    capture::{self as cap, At, Card, Options, Pipe, Step, Trouble, Why},
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MINUTES: [u64; 4] = [1, 5, 15, 60];
const MEGABYTES: [u64; 3] = [10, 100, 1000];
/// A PROD host: the second press counts from one second after the first until this.
const ARMED: Duration = Duration::from_secs(10);

/// How many hosts are offered.
const MAX_HOSTS: usize = 20;

enum State {
    Idle,
    /// Asked the program, which has not begun yet.
    Starting,
    Recording {
        packets: u64,
        bytes: u64,
    },
    Saved {
        packets: u64,
        bytes: u64,
        why: Why,
        problem: Option<String>,
    },
    Trouble(Trouble),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Cards,
    Start,
}

pub struct CaptureView {
    /// "This computer" is offered ([`crate::platform::CAPTURE_HERE`]).
    here: bool,
    hosts: TargetSource,
    /// Hosts with an SSH tab, when the page was shown.
    list: Vec<DeployTarget>,
    /// The chosen one; `None`: this computer. The connection itself and not its label: two hosts behind different jump
    /// hosts can have the same address and name.
    place: Option<DeployTarget>,
    card: Entity<TextInput>,
    cards: Vec<Card>,
    filter: Entity<TextInput>,
    headers: bool,
    sudo: bool,
    minutes: u64,
    megabytes: u64,
    state: State,
    file: Option<PathBuf>,
    /// Delete was pressed: its question is open.
    drop_asked: bool,
    /// The program was asked to end and nobody saw it end.
    left: bool,
    run: Option<Run>,
    listing: Option<Run>,
    /// The first press on a PROD host: when, and which button.
    armed: Option<(Instant, Act)>,
    error: Option<String>,
    wireshark: Option<PathBuf>,
    _task: Option<Task<()>>,
    _list: Option<Task<()>>,
    _look: Option<Task<()>>,
}

/// Runs the engine's command over the SSH connection of a tab.
fn over(link: myxterm_sshterm::EngineLink) -> cap::Open {
    Box::new(move |command| {
        Box::pin(async move {
            let (io, errors) = link.open_exec_with_errors(command).await?;
            let pipe: Box<dyn Pipe> = Box::new(io);
            Ok((pipe, errors))
        })
    })
}

impl CaptureView {
    pub fn new(hosts: TargetSource, cx: &mut Context<Self>) -> CaptureView {
        let field = |hint: &str, max: usize, cx: &mut Context<Self>| {
            let hint = hint.to_string();
            cx.new(move |cx| {
                TextInput::new(&hint, "", cx)
                    .mono()
                    .first_line_paste()
                    .max_len(max)
            })
        };
        CaptureView {
            here: crate::platform::CAPTURE_HERE,
            hosts,
            list: Vec::new(),
            place: None,
            card: field("eth0", 128, cx), // l10n: not-ui an example card
            cards: Vec::new(),
            filter: field(
                tr!("empty: everything. Example: host 192.0.2.1 and port 53"),
                cap::MAX_FILTER,
                cx,
            ),
            headers: false,
            sudo: false,
            minutes: 5,
            megabytes: 100,
            state: State::Idle,
            file: None,
            drop_asked: false,
            left: false,
            run: None,
            listing: None,
            armed: None,
            error: None,
            wireshark: None,
            _task: None,
            _list: None,
            _look: None,
        }
    }

    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    /// The page came up: which hosts could be asked, and whether Wireshark is there. Nothing is started.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        let empty = self.here && self.card.read(cx).text().is_empty();
        let look = cx.background_executor().spawn(async move {
            let card = empty.then(own_card).flatten();
            (card, crate::platform::wireshark())
        });
        self._look = Some(cx.spawn(async move |this, cx| {
            // Outside of whatever is being changed now: the list is read from the window.
            let _ = this.update(cx, |v, cx| v.hosts_again(cx));
            let (card, wireshark) = look.await;
            let _ = this.update(cx, |v, cx| {
                v.wireshark = wireshark;
                if let Some(card) = card
                    && v.place.is_none()
                    && v.card.read(cx).text().is_empty()
                {
                    v.card.update(cx, |t, cx| t.set_text(&card, cx));
                }
                cx.notify();
            });
        }));
    }

    fn hosts_again(&mut self, cx: &mut Context<Self>) {
        self.list = (self.hosts)(cx);
        // The session may have been marked PROD, or renamed, since it was chosen.
        if let Some(place) = &mut self.place
            && let Some(now) = self.list.iter().find(|t| t.link.same(&place.link))
        {
            *place = now.clone();
        }
        // Routers, switches and Windows servers have no shell for it (review S5).
        self.list
            .retain(|t| !no_shell(t.link.server_software().as_deref()));
        self.list.truncate(MAX_HOSTS);
        cx.notify();
    }

    /// Where the engine listens. `Err`: the chosen host's tab is gone.
    fn at(&self) -> Result<At, String> {
        match &self.place {
            None if self.here => Ok(At::Here),
            None => Err(tr!("Choose a host with an open SSH tab first.").into()),
            Some(t) if t.link.is_up() => Ok(At::Host(over(t.link.clone()))),
            Some(_) => Err(tr!("The connection of this tab has ended. Connect it again and choose the host once more.").into()),
        }
    }

    fn is_at(&self, t: &DeployTarget) -> bool {
        self.place.as_ref().is_some_and(|p| p.link.same(&t.link))
    }

    fn choose(&mut self, place: Option<DeployTarget>, cx: &mut Context<Self>) {
        if place
            .as_ref()
            .map_or(self.place.is_none(), |t| self.is_at(t))
        {
            return;
        }
        self.place = place;
        self.cards.clear();
        // With what is still on its way: the cards of another host (review S3).
        (self.listing, self._list) = (None, None);
        (self.armed, self.error) = (None, None);
        // Allowed for one host, not for the next.
        self.sudo = false;
        self.state = State::Idle;
        // The card's name is another one there. Linux has one for all of them.
        let card = match self.place {
            Some(_) => "any",
            None => "",
        };
        self.card.update(cx, |t, cx| t.set_text(card, cx));
        if self.place.is_none() {
            self.shown(cx);
        }
        cx.notify();
    }

    /// Whether the press counts: at once, or on a PROD host the second one.
    fn sure(&mut self, act: Act, cx: &mut Context<Self>) -> bool {
        self.hosts_again(cx);
        let Some(t) = self.place.as_ref().filter(|t| t.prod) else {
            return true;
        };
        let label = t.label.clone();
        let old = (self.armed.filter(|a| a.1 == act)).map(|a| a.0.elapsed());
        if old.is_some_and(|e| e >= Duration::from_secs(1) && e <= ARMED) {
            self.armed = None;
            return true;
        }
        if old.is_none_or(|e| e > ARMED) {
            self.armed = Some((Instant::now(), act));
        }
        self.error = Some(tr!(
            safety,
            "{host} is PROD. This starts a program there. Press once more to go on.",
            host = label
        ));
        cx.notify();
        false
    }

    fn list_cards(&mut self, cx: &mut Context<Self>) {
        if self.listing.is_some() || !self.sure(Act::Cards, cx) {
            return;
        }
        self.error = None;
        let at = match self.at() {
            Ok(a) => a,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        match cap::cards(at, move |e| {
            let _ = tx.unbounded_send(e);
        }) {
            Err(e) => self.error = Some(e),
            Ok(run) => {
                self.listing = Some(run);
                self._list = Some(cx.spawn(async move |this, cx| {
                    while let Some(e) = rx.next().await {
                        let _ = this.update(cx, |v, cx| {
                            match e {
                                Event::Capture(Step::Cards(c)) => v.cards = c,
                                Event::Capture(Step::Trouble(t)) => {
                                    v.error = Some(v.trouble(&t));
                                }
                                Event::Finished(_) => v.listing = None,
                                _ => {}
                            }
                            cx.notify();
                        });
                    }
                }));
            }
        }
        cx.notify();
    }

    fn options(&self, cx: &Context<Self>) -> Result<Options, String> {
        Options {
            card: self.card.read(cx).text(),
            filter: self.filter.read(cx).text(),
            headers: self.headers,
            max_bytes: self.megabytes * 1_000_000,
            max_time: Duration::from_secs(self.minutes * 60),
            sudo: self.sudo && self.place.is_some(),
        }
        .check()
    }

    /// Asks for the file, then records into it.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        let o = match self.options(cx).and_then(|o| self.at().map(|_| o)) {
            Ok(o) => o,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        if !self.sure(Act::Start, cx) {
            return;
        }
        self.error = None;
        let place = self.place.clone();
        let host = place.as_ref().and_then(|p| p.label.split(' ').next());
        let stamp = jiff::ZonedDateTime::now()
            .strftime("%Y%m%d-%H%M%S")
            .to_string();
        let name = cap::file_name(host.unwrap_or(&o.card), &stamp);
        let rx =
            crate::system_dialog::save_path(&crate::platform::downloads_dir(), Some(&name), cx);
        self._task = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
            let begun = this.update(cx, |v, cx| {
                // The dialog took time: for the host that was confirmed, or not at all.
                let same = match (&v.place, &place) {
                    (Some(a), Some(b)) => a.link.same(&b.link),
                    (a, b) => a.is_none() && b.is_none(),
                };
                if !same || v.running() {
                    return false;
                }
                v.begin(o, path, tx, cx)
            });
            if !begun.unwrap_or(false) {
                return;
            }
            while let Some(e) = rx.next().await {
                if this.update(cx, |v, cx| v.handle(e, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn begin(
        &mut self,
        o: Options,
        path: PathBuf,
        tx: futures::channel::mpsc::UnboundedSender<Event>,
        cx: &mut Context<Self>,
    ) -> bool {
        let run = self.at().and_then(|at| {
            cap::capture(at, o, path.clone(), move |e| {
                let _ = tx.unbounded_send(e);
            })
        });
        cx.notify();
        match run {
            Ok(run) => {
                (self.run, self.file, self.state) = (Some(run), Some(path), State::Starting);
                (self.left, self.drop_asked) = (false, false);
                true
            }
            Err(e) => {
                self.error = Some(e);
                false
            }
        }
    }

    pub(crate) fn handle(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::Capture(Step::Recording) => {
                self.state = State::Recording {
                    packets: 0,
                    bytes: 0,
                };
            }
            Event::Capture(Step::Count { packets, bytes }) => {
                self.state = State::Recording { packets, bytes };
            }
            Event::Capture(Step::Saved {
                packets,
                bytes,
                why,
                problem,
            }) => {
                self.state = State::Saved {
                    packets,
                    bytes,
                    why,
                    problem,
                };
            }
            Event::Capture(Step::Left) => self.left = true,
            Event::Capture(Step::Trouble(t)) => self.state = State::Trouble(t),
            Event::Finished(o) => {
                self.run = None;
                if matches!(self.state, State::Starting | State::Recording { .. }) {
                    self.state = State::Idle;
                }
                if let Outcome::Failed(e) = o {
                    self.error = Some(e);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// What is wrong and what to do, by the system it happened on.
    fn trouble(&self, t: &Trouble) -> String {
        let here = self.place.is_none();
        match t {
            Trouble::NoProgram if !here => tr!("There is no tcpdump on this host. Install the package \u{201c}tcpdump\u{201d} there.").into(),
            Trouble::NoProgram if cfg!(windows) => tr!("Wireshark isn't installed on this computer. Install it from wireshark.org together with Npcap, which its installer offers.").into(),
            Trouble::NoProgram => tr!("Neither tcpdump nor Wireshark's dumpcap is on this computer. Install one of them.").into(),
            Trouble::NoRights if !here && self.sudo => tr!("Not even sudo may capture packets on this host.").into(),
            Trouble::NoRights if !here => tr!("Your user on this host may not capture packets. Switch on sudo above if it works without a password for you, or let the host's administrator run: setcap cap_net_raw,cap_net_admin+eip /usr/sbin/tcpdump").into(),
            Trouble::NoRights if cfg!(target_os = "macos") => tr!("macOS lets only administrators capture packets. Wireshark's installer has \u{201c}ChmodBPF\u{201d}, which allows it for your user. MyXterm doesn't ask for more rights by itself.").into(),
            Trouble::NoRights if cfg!(windows) => tr!("Windows doesn't let your user capture packets: Npcap was installed for administrators only. Install it again without that choice.").into(),
            Trouble::NoRights => tr!("Your user may not capture packets. Add it to the group \u{201c}wireshark\u{201d} and sign in again (Debian: first dpkg-reconfigure wireshark-common). MyXterm doesn't ask for more rights by itself.").into(),
            Trouble::Sudo => tr!("sudo on this host wants a password, doesn't allow tcpdump, or wouldn't let MyXterm end it again. Nothing was started. An administrator can allow tcpdump there without a password, and kill if that isn't enough.").into(),
            Trouble::Own => tr!("This host doesn't say which connection is MyXterm's own, so it can't be left out. Enter a filter, such as: not port 22").into(),
            Trouble::NoCard => tr!("There is no network card with this name. \u{201c}List cards\u{201d} shows them.").into(),
            Trouble::Filter(said) => tr!("The filter wasn't understood: {text}", text = said),
            Trouble::Other(said) if said.is_empty() => tr!("The capture ended without saying why.").into(),
            Trouble::Other(said) => tr!("The capture didn't work: {m}", m = said),
        }
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut places = div().flex().flex_wrap().gap_2().when(self.here, |d| {
            d.child(
                chip("cap-here", self.place.is_none(), this_computer())
                    .debug_selector(|| "cap-here".into())
                    .on_click(cx.listener(|v, _, _, cx| v.choose(None, cx))),
            )
        });
        for (i, t) in self.list.iter().enumerate() {
            let to = t.clone();
            places = places.child(
                chip(("cap-host", i), self.is_at(t), t.label.clone())
                    .when(t.prod, |d| {
                        d.child(
                            div()
                                .ml_1()
                                // l10n: not-ui the PROD plate
                                .child(crate::workspace::plate("PROD".into(), color::PROD, false)),
                        )
                    })
                    .on_click(cx.listener(move |v, _, _, cx| v.choose(Some(to.clone()), cx))),
            );
        }
        let mut cards = div().flex().flex_wrap().gap_2();
        let now = self.card.read(cx).text();
        for (i, card) in self.cards.iter().enumerate() {
            let name = card.name.clone();
            let text = match &card.about {
                Some(a) => format!("{name} \u{00b7} {a}"),
                None => name.clone(),
            };
            cards = cards.child(
                chip(("cap-card", i), name == now, text).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.card.update(cx, |t, cx| t.set_text(&name, cx));
                        cx.notify();
                    },
                )),
            );
        }
        let mut limits = div().flex().flex_wrap().items_center().gap_2();
        for m in MINUTES {
            limits = limits.child(
                chip(
                    ("cap-min", m as usize),
                    m == self.minutes,
                    tr!("{n} min", n = m),
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.minutes = m;
                    cx.notify();
                })),
            );
        }
        limits = limits.child(caption(tr!(ctx = "a time, or a size", "or")));
        for m in MEGABYTES {
            limits = limits.child(
                chip(
                    ("cap-mb", m as usize),
                    m == self.megabytes,
                    format!("{m} MB"),
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.megabytes = m;
                    cx.notify();
                })),
            );
        }
        let armed =
            (self.armed).is_some_and(|(at, act)| act == Act::Start && at.elapsed() <= ARMED);
        form_card()
            .child(form_row(
                tr!(ctx = "network tools form", "Where"),
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(places)
                    .child(caption(tr!(
                        "A host is offered while an SSH tab to it is open. Only servers with OpenSSH or Dropbear are offered, not Windows: it takes a Unix shell that can run tcpdump."
                    )))
                    .into_any_element(),
            ))
            .child(form_row(
                tr!(ctx = "network tools form", "Network card"),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.card.clone()))
                    .child(
                        Workspace::button("cap-list", "list", tr!("List cards"), false)
                            .on_click(cx.listener(|v, _, _, cx| v.list_cards(cx))),
                    )
                    .into_any_element(),
            ))
            .when(!self.cards.is_empty(), |d| {
                d.child(form_row("", cards.into_any_element()))
            })
            .child(form_row(
                tr!(ctx = "network tools form", "Filter"),
                self.filter.clone().into_any_element(),
            ))
            .child(form_row(
                "",
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        check_box(
                            "cap-headers",
                            self.headers,
                            tr!("Only the first 128 bytes of each packet"),
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.headers = !v.headers;
                            cx.notify();
                        })),
                    )
                    .when(self.place.is_some(), |d| {
                        d.child(
                            check_box(
                                "cap-sudo",
                                self.sudo,
                                tr!("Use sudo there (only without a password)"),
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.sudo = !v.sudo;
                                cx.notify();
                            })),
                        )
                    })
                    .into_any_element(),
            ))
            .child(form_row(
                tr!(ctx = "network tools form", "Stops after"),
                limits.into_any_element(),
            ))
            .child(form_row(
                "",
                caption(if cfg!(windows) {
                    tr!("The file holds everything that goes over the wire, passwords of unencrypted logins too. Save it where only you can read it, not in a folder that is synced to a cloud. Capture only where you are allowed to.")
                } else {
                    tr!("The file holds everything that goes over the wire, passwords of unencrypted logins too. Only your user can read it; don't save it in a folder that is synced to a cloud. Capture only where you are allowed to.")
                })
                    .into_any_element(),
            ))
            .children(self.message())
            .child(
                div().flex().justify_end().pt_1().child(
                    Workspace::button(
                        "cap-start",
                        "chevron-right",
                        if armed {
                            tr!(safety, "Capture on PROD\u{2026}")
                        } else {
                            tr!("Start\u{2026}")
                        },
                        true,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.start(cx))),
                ),
            )
    }

    fn message(&self) -> Option<gpui::Div> {
        let text = match (&self.error, &self.state) {
            (Some(e), _) => e.clone(),
            (None, State::Trouble(t)) => self.trouble(t),
            _ => return None,
        };
        Some(
            div()
                .debug_selector(|| "cap-message".into())
                .text_color(c(color::ERROR))
                .child(text),
        )
    }

    fn progress(&self, packets: Option<(u64, u64)>, cx: &mut Context<Self>) -> gpui::Div {
        let file = self.file.as_ref().map(|f| f.display().to_string());
        let (place, prod) = match &self.place {
            Some(t) => (t.label.clone(), t.prod),
            None => (this_computer().into(), false),
        };
        form_card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::WARN))
                    .child(div().size(px(8.0)).rounded_full().bg(c(color::WARN)))
                    .child(match packets {
                        Some((p, b)) => counted(p, b),
                        None => tr!("The capture is starting\u{2026}").into(),
                    }),
            )
            .child(form_row(
                tr!(ctx = "network tools form", "Where"),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .when(prod, |d| {
                        // l10n: not-ui the PROD plate
                        d.child(crate::workspace::plate("PROD".into(), color::PROD, false))
                    })
                    .child(format!("{place} \u{00b7} {}", self.card.read(cx).text()))
                    .into_any_element(),
            ))
            .child(form_row(
                tr!(ctx = "network tools form", "File"),
                mono(file.unwrap_or_default()).into_any_element(),
            ))
            .child(
                div().flex().justify_end().pt_1().child(
                    Workspace::button(
                        "cap-stop",
                        "close",
                        tr!(ctx = "network tools", "Stop"),
                        false,
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        if let Some(r) = &v.run {
                            r.stop();
                        }
                        cx.notify();
                    })),
                ),
            )
    }

    /// Asks first; the answer is a button of its own.
    fn delete(&mut self, yes: bool, cx: &mut Context<Self>) {
        if !yes {
            self.drop_asked = true;
        } else if self.drop_asked
            && let Some(file) = self.file.take()
        {
            self.drop_asked = false;
            match std::fs::remove_file(&file) {
                Ok(()) => (self.state, self.error) = (State::Idle, None),
                Err(e) => {
                    self.error = Some(tr!(
                        "Couldn't delete {path}: {e}",
                        path = file.display(),
                        e = e
                    ));
                    self.file = Some(file);
                }
            }
        }
        cx.notify();
    }

    fn saved(
        &self,
        packets: u64,
        bytes: u64,
        why: Why,
        problem: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let file = self.file.clone().unwrap_or_default();
        let shown = file.clone();
        let why = match why {
            Why::Stopped => tr!(ctx = "network tools status", "Stopped"),
            Why::Time => tr!("Stopped: the chosen time is over."),
            Why::Size => tr!("Stopped: the file has the chosen size."),
            Why::Ended => tr!(
                "The capture ended by itself: the program or the connection stopped. The file has everything up to then."
            ),
        };
        form_card()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(counted(packets, bytes)),
            )
            .child(match problem {
                Some(m) => div().text_color(c(color::ERROR)).child(tr!(
                    "The capture broke off: {m}. The file has the packets up to then.",
                    m = m
                )),
                None => div().text_color(c(color::TEXT_SECONDARY)).child(why),
            })
            .child(mono(file.display().to_string()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when_some(self.wireshark.clone(), |d, program| {
                        d.child(
                            Workspace::button(
                                "cap-wireshark",
                                "link",
                                tr!("Open in Wireshark"),
                                false,
                            )
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    if let Err(e) =
                                        crate::platform::open_in_wireshark(&program, &file)
                                    {
                                        v.error = Some(tr!("Wireshark didn't start: {m}", m = e));
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(
                        Workspace::button("cap-folder", "folder", tr!("Show the file"), false)
                            .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&shown))),
                    )
                    .child(
                        Workspace::button("cap-delete", "trash", tr!("Delete the file"), false)
                            .debug_selector(|| "cap-delete".into())
                            .on_click(cx.listener(|v, _, _, cx| v.delete(false, cx))),
                    ),
            )
            .when(self.drop_asked, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .text_color(c(color::WARN))
                        .child(tr!(
                            "Delete this file for good? It doesn't go to the trash."
                        ))
                        .child(
                            Workspace::button_kind(
                                "cap-delete-yes",
                                "trash",
                                tr!("Yes, delete"),
                                crate::workspace::ButtonKind::Danger,
                            )
                            .debug_selector(|| "cap-delete-yes".into())
                            .on_click(cx.listener(|v, _, _, cx| v.delete(true, cx))),
                        ),
                )
            })
    }
}

/// The server's identification says that there is no Unix shell. Before the sign-in nothing is known; then no host is
/// offered anyway.
fn no_shell(software: Option<&str>) -> bool {
    software.is_some_and(|s| !crate::monitor::may_ask(Some(s)))
}

fn this_computer() -> &'static str {
    tr!(ctx = "packet capture", "This computer")
}

fn mono(text: String) -> gpui::Div {
    div()
        .min_w_0()
        .max_w_full()
        .truncate()
        .font_family(theme::MONO_FONT)
        .text_size(px(size::UI_SECONDARY))
        .child(text)
}

fn counted(packets: u64, bytes: u64) -> String {
    myxterm_l10n::trn!(
        n = packets,
        one = "{n} packet, {size}",
        other = "{n} packets, {size}",
        size = crate::file_list::human_size(bytes)
    )
}

/// The card this computer's own traffic uses.
fn own_card() -> Option<String> {
    let main = myxterm_nettools::own::main_address()?;
    let all = myxterm_nettools::own::addresses();
    // Windows wants the driver's name for it, which only its list has.
    all.into_iter()
        .find(|o| o.ip == main && !cfg!(windows))
        .map(|o| o.card)
}

impl Render for CaptureView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut d = div().flex().flex_col().gap_4().when(self.left, |d| {
            d.child(
                div()
                    .debug_selector(|| "cap-left".into())
                    .text_color(c(color::WARN))
                    .child(tr!("MyXterm didn't see the program end. It may still be listening; where it ran, this shows it: pgrep -l tcpdump")),
            )
        });
        match &self.state {
            State::Starting => return d.child(self.progress(None, cx)),
            State::Recording { packets, bytes } => {
                return d.child(self.progress(Some((*packets, *bytes)), cx));
            }
            State::Saved {
                packets,
                bytes,
                why,
                problem,
            } => d = d.child(self.saved(*packets, *bytes, *why, problem.as_deref(), cx)),
            State::Idle | State::Trouble(_) => {}
        }
        let idle = matches!(self.state, State::Idle);
        d.child(self.form(cx)).when(idle, |d| {
            d.child(
                div()
                    .pt_6()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(icon("pulse", 28.0, color::TEXT_TERTIARY))
                    .child(tr!(
                        "Nothing is recorded until you press Start and choose a file."
                    )),
            )
        })
    }
}

#[cfg(all(test, target_os = "macos"))]
impl CaptureView {
    /// A made-up host and a finished capture; nothing runs.
    pub(crate) fn show_for_test(&mut self, saved: bool, cx: &mut Context<Self>) {
        self._look = None;
        let card = |name: &str, about: &str| Card {
            name: name.into(),
            about: (!about.is_empty()).then(|| about.into()),
        };
        self.cards = vec![
            card("en0", "Wi-Fi"),
            card("en7", "USB LAN"),
            card("lo0", "Loopback"),
        ];
        self.card.update(cx, |t, cx| t.set_text("en0", cx));
        self.filter
            .update(cx, |t, cx| t.set_text("host 192.0.2.1 and port 53", cx));
        self.wireshark = Some("/usr/bin/true".into());
        if saved {
            self.file = Some("/Users/me/Downloads/en0-20260102-0304.pcap".into());
            self.state = State::Saved {
                packets: 1204,
                bytes: 1_400_000,
                why: Why::Time,
                problem: None,
            };
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::rc::Rc;

    fn view(cx: &mut TestAppContext) -> (Entity<CaptureView>, &mut gpui::VisualTestContext) {
        let none: TargetSource = Rc::new(|_| Vec::new());
        cx.add_window_view(|_, cx| CaptureView::new(none, cx))
    }

    fn host(label: &str, prod: bool) -> DeployTarget {
        DeployTarget {
            label: label.into(),
            prod,
            link: myxterm_sshterm::EngineLink::default(),
        }
    }

    /// Two tabs can say the same address and mean two hosts; and a session marked PROD after it was chosen counts.
    #[gpui::test]
    fn the_connection_counts_not_its_name(cx: &mut TestAppContext) {
        let all = Rc::new(std::cell::RefCell::new(vec![
            host("root@192.0.2.1", false),
            host("root@192.0.2.1", false),
        ]));
        let from = all.clone();
        let source: TargetSource = Rc::new(move |_| from.borrow().clone());
        let (v, cx) = cx.add_window_view(|_, cx| CaptureView::new(source, cx));
        v.update(cx, |v, cx| {
            v.hosts_again(cx);
            let second = v.list[1].clone();
            v.sudo = true;
            // The list of the place before is still on its way.
            v._list = Some(cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |v, _| {
                    v.cards = vec![Card {
                        name: "of-another-host".into(),
                        about: None,
                    }];
                });
            }));
            v.choose(Some(second), cx);
            assert!(!v.sudo, "sudo is switched on for each host");
            assert!(!v.is_at(&v.list[0]) && v.is_at(&v.list[1]));
            assert!(v.sure(Act::Start, cx));
            all.borrow_mut()[1].prod = true;
            assert!(!v.sure(Act::Start, cx), "PROD now: asks once more");
            assert!(
                !v.sure(Act::Start, cx),
                "a double-click isn't a second press"
            );
            v.armed = v.armed.map(|(at, act)| (at - Duration::from_secs(2), act));
            assert!(
                !v.sure(Act::Cards, cx),
                "the other button is another question"
            );
            v.armed = Some((Instant::now() - Duration::from_secs(2), Act::Start));
            assert!(v.sure(Act::Start, cx));
            assert!(!v.sure(Act::Start, cx), "only once");
        });
        cx.run_until_parked();
        v.read_with(cx, |v, _| assert!(v.cards.is_empty(), "review S3"));
    }

    #[gpui::test]
    fn wrong_input_starts_nothing(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        v.update(cx, |v, cx| {
            v.start(cx);
            assert!(v.error.is_some() && !v.running(), "no card");
            v.card.update(cx, |t, cx| t.set_text("eth0", cx));
            v.filter.update(cx, |t, cx| t.set_text("$(id)", cx));
            v.start(cx);
            assert!(v.error.is_some() && !v.running(), "not a filter");
            v.filter.update(cx, |t, cx| t.set_text("", cx));
            // Its tab was closed meanwhile.
            v.place = Some(host("root@gone", false));
            v.start(cx);
            assert!(v.error.is_some() && !v.running(), "no such tab");
            assert!(v.at().is_err());
        });
    }

    #[gpui::test]
    fn the_page_follows_the_capture(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        cx.simulate_resize(gpui::size(px(800.0), px(900.0)));
        v.update(cx, |v, cx| {
            v.state = State::Starting;
            v.handle(Event::Capture(Step::Recording), cx);
            v.handle(
                Event::Capture(Step::Count {
                    packets: 3,
                    bytes: 300,
                }),
                cx,
            );
            assert!(matches!(
                v.state,
                State::Recording {
                    packets: 3,
                    bytes: 300
                }
            ));
            v.handle(Event::Capture(Step::Trouble(Trouble::NoRights)), cx);
            v.handle(Event::Finished(Outcome::Done), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("cap-message").is_some(), "it is said");
        v.update(cx, |v, cx| {
            let saved = Step::Saved {
                packets: 3,
                bytes: 300,
                why: Why::Ended,
                problem: Some("No space left on device".into()),
            };
            v.handle(Event::Capture(Step::Left), cx);
            v.handle(Event::Capture(saved), cx);
            v.handle(Event::Finished(Outcome::Done), cx);
            assert!(matches!(v.state, State::Saved { .. }));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("cap-left").is_some(), "it may still run");
    }

    /// Review S1: a file with everybody's traffic can be deleted where it is named, with a question that a double click
    /// doesn't answer.
    #[gpui::test]
    fn a_capture_can_be_deleted(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("folder");
        let file = dir.path().join("a.pcap");
        std::fs::write(&file, "x").expect("write");
        let (v, cx) = view(cx);
        cx.simulate_resize(gpui::size(px(1000.0), px(1000.0)));
        v.update(cx, |v, cx| {
            v.file = Some(file.clone());
            let saved = Step::Saved {
                packets: 1,
                bytes: 1,
                why: Why::Ended,
                problem: Some("No space left on device".into()),
            };
            v.handle(Event::Capture(saved), cx);
        });
        cx.run_until_parked();
        let press = |what: &'static str, cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds(what).expect("the button").center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        press("cap-delete", cx);
        assert!(file.exists(), "a double click is no answer");
        press("cap-delete-yes", cx);
        assert!(!file.exists());
        v.read_with(cx, |v, _| {
            assert!(matches!(v.state, State::Idle) && v.file.is_none());
        });
    }

    /// The App Store edition: hosts only (review M2).
    #[gpui::test]
    fn without_this_computer(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        cx.simulate_resize(gpui::size(px(1000.0), px(1000.0)));
        v.update(cx, |v, cx| {
            v.here = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("cap-here").is_some());
        v.update(cx, |v, cx| {
            v.here = false;
            v.card.update(cx, |t, cx| t.set_text("en0", cx));
            v.start(cx);
            assert!(v.error.is_some() && !v.running());
            v.error = None;
            v.list_cards(cx);
            assert!(v.error.is_some() && v.listing.is_none());
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("cap-here").is_none());
    }

    #[test]
    fn network_devices_are_left_out() {
        for no in [
            "SSH-2.0-Cisco-1.25",
            "SSH-2.0-ROSSSH",
            "SSH-2.0-OpenSSH_for_Windows_9.5",
        ] {
            assert!(no_shell(Some(no)), "{no}");
        }
        for yes in [
            None,
            Some("SSH-2.0-OpenSSH_9.9"),
            Some("SSH-2.0-dropbear_2024.86"),
        ] {
            assert!(!no_shell(yes), "{yes:?}");
        }
    }
}
