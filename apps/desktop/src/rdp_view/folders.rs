//! Shared folders in the tab (PROTO-107): opening them, the question before the first connection, the strip's mark and
//! "Stop". What may be shared without asking is decided in [`crate::rdp_shares`], file by file in `myxterm-rdp-folders`.

use super::*;
use crate::rdp_shares::{self, ARMED, Live, Ready};
use myxterm_rdp::proto::FolderState;
use myxterm_rdp_folders::Folders;
use myxterm_rdp_folders::approvals::{self, Agreement};
use myxterm_tunnels::stdio::StdioChild;

/// A connection that waits for the answer to "Share folders with …?".
pub(super) struct Dial {
    engine: PathBuf,
    request: ConnectRequest,
    ready: Ready,
    wanted: Agreement,
}

impl RdpView {
    /// Opens the session's folders (off the UI thread), asks if it has to, then connects.
    pub(super) fn open_folders(
        &mut self,
        engine: PathBuf,
        request: ConnectRequest,
        cx: &mut Context<Self>,
    ) {
        self.phase = Phase::Connecting(Stage::Connecting);
        if self.shares.off || self.shares.wanted.is_empty() {
            self.dial(engine, request, Ready::default(), cx);
            return;
        }
        let specs = self.shares.wanted.clone();
        let file = self.shares.file.clone();
        let mut wanted = Agreement {
            // An unsaved session has nothing an agreement could belong to.
            session: if self.saved {
                self.entry.id.clone()
            } else {
                String::new()
            },
            // An agreement is for the computer behind this gateway, not for another one of that name.
            host: self.record_host(),
            port: self.port,
            pin: request.pin,
            folders: Vec::new(),
        };
        let hold = self.shares.hold(&wanted.session);
        let open = cx.background_executor().spawn(async move {
            let ready = Ready::open(&specs, hold);
            wanted.folders = ready.list();
            let known = file.is_some_and(|f| approvals::agreed(&f, &wanted));
            (ready, wanted, known)
        });
        self.folders_task = Some(cx.spawn(async move |this, cx| {
            let (ready, wanted, known) = open.await;
            let _ = this.update(cx, |v, cx| {
                let dial = Dial {
                    engine,
                    request,
                    ready,
                    wanted,
                };
                v.folders_opened(dial, known, cx)
            });
        }));
    }

    pub(super) fn folders_opened(&mut self, dial: Dial, known: bool, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Connecting(_)) || self.client.is_some() {
            return;
        }
        if !dial.ready.failed.is_empty() {
            self.notice = Some((dial.ready.failed.join(" "), true));
        }
        self.shares.known = known;
        if self
            .shares
            .must_ask(&dial.ready, self.prod, &dial.wanted, known)
        {
            self.phase = Phase::Share(Box::new(dial));
            cx.notify();
            return;
        }
        if !known && !dial.ready.opened.is_empty() {
            // Agreed in this tab before; now maybe with the certificate that was trusted since.
            self.shares.agree(&dial.ready, self.prod, dial.wanted);
        }
        self.dial(dial.engine, dial.request, dial.ready, cx);
    }

    /// The answer to the question.
    pub(super) fn answer_share(&mut self, share: bool, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Share(_)) {
            return;
        }
        let Phase::Share(dial) =
            std::mem::replace(&mut self.phase, Phase::Connecting(Stage::Connecting))
        else {
            return;
        };
        if share && !dial.ready.held.is_empty() {
            self.open_held(*dial, cx);
            return;
        }
        let Dial {
            engine,
            request,
            ready,
            wanted,
        } = *dial;
        let ready = if share {
            self.shares.agree(&ready, self.prod, wanted);
            ready
        } else {
            self.shares.off = true;
            Ready::default()
        };
        self.dial(engine, request, ready, cx);
    }

    /// The person agreed: now the network folders are opened too. All of them again, so that names and places are judged
    /// together; what turns out to be something else than the question said is asked once more.
    fn open_held(&mut self, asked: Dial, cx: &mut Context<Self>) {
        cx.notify();
        let specs = self.shares.wanted.clone();
        let open = cx
            .background_executor()
            .spawn(async move { Ready::open(&specs, |_| false) });
        self.folders_task = Some(cx.spawn(async move |this, cx| {
            let ready = open.await;
            let _ = this.update(cx, |v, cx| {
                if !matches!(v.phase, Phase::Connecting(_)) || v.client.is_some() {
                    return;
                }
                if !ready.failed.is_empty() {
                    v.notice = Some((ready.failed.join(" "), true));
                }
                let as_asked = ready.as_asked(&asked.ready);
                let dial = Dial {
                    wanted: Agreement {
                        folders: ready.list(),
                        ..asked.wanted
                    },
                    ready,
                    ..asked
                };
                if as_asked {
                    if !dial.ready.opened.is_empty() {
                        v.shares.agree(&dial.ready, v.prod, dial.wanted);
                    }
                    v.dial(dial.engine, dial.request, dial.ready, cx);
                } else {
                    v.phase = Phase::Share(Box::new(dial));
                    cx.notify();
                }
            });
        }));
    }

    fn dial(
        &mut self,
        engine: PathBuf,
        request: ConnectRequest,
        ready: Ready,
        cx: &mut Context<Self>,
    ) {
        if request.relayed {
            self.open_way(engine, request, ready, cx);
        } else {
            self.launch(engine, request, ready, None, cx);
        }
    }

    /// Starts the helper, speaking through `child` where the way goes through an SSH session. Only what is in `ready` is
    /// shared.
    pub(super) fn launch(
        &mut self,
        engine: PathBuf,
        mut request: ConnectRequest,
        ready: Ready,
        child: Option<StdioChild>,
        cx: &mut Context<Self>,
    ) {
        // Whatever returns early ends the stream; never on the UI thread.
        let child = child.map(ssh::Stream::new);
        // The question may have stood there for an hour.
        let asked = (request.pin, request.gateway.as_ref().and_then(|g| g.pin));
        match self.stored_pins() {
            Ok(pins) if pins == asked => {}
            Ok(_) => {
                let changed = tr!(
                    safety,
                    "The trusted certificate for this host was changed meanwhile. Press Connect again."
                );
                self.back_to_card(Some(changed.into()), cx);
                return;
            }
            Err(e) => {
                self.back_to_card(Some(e), cx);
                return;
            }
        }
        let share = !ready.opened.is_empty();
        self.sequence = Some(
            myxterm_rdp::Sequence::new(request.policy, request.pin)
                .with_gateway(request.gateway.as_ref())
                .with_sound(self.play_sound)
                .with_folders(share),
        );
        let wake = self.wake.clone();
        let wake = Box::new(move || {
            let _ = wake.unbounded_send(());
        });
        #[cfg(test)]
        self.sent_for_test.push(match request.relayed {
            true => format!(
                "Relayed({:?}, {}, {})",
                request.address_host, request.address_port, request.server_name
            ),
            false => format!("Dial(share: {share})"),
        });
        let client = if share {
            let list: Vec<(String, bool)> = (ready.opened.iter())
                .map(|o| (o.name.clone(), o.changes))
                .collect();
            request.folders = list.iter().map(|(name, _)| name.clone()).collect();
            let folders = Arc::new(Folders::new(ready.opened));
            self.shares.live = Some(Live {
                folders: folders.clone(),
                list,
                state: FolderState::Waiting,
            });
            match child {
                Some(c) => Client::spawn_relayed_beside(&engine, request, wake, folders)
                    .and_then(|(cl, relay)| self.ssh.carry(c, relay, &self.wake).map(|()| cl)),
                None => Client::spawn_beside(&engine, request, wake, folders),
            }
        } else {
            match child {
                Some(c) => Client::spawn_relayed(&engine, request, wake)
                    .and_then(|(cl, relay)| self.ssh.carry(c, relay, &self.wake).map(|()| cl)),
                None => Client::spawn(&engine, request, wake),
            }
        };
        match client {
            Ok(cl) => {
                self.client = Some(cl);
                self.phase = Phase::Connecting(Stage::Connecting);
                self.resize_unavailable = false;
                self.pointer = CursorStyle::Arrow;
                self.remote = (0, 0);
            }
            Err(e) => {
                self.shares.end();
                self.phase = Phase::Ended {
                    text: tr!("Couldn't start the RDP engine: {e}", e = e),
                    error: true,
                    summary: None,
                };
            }
        }
        cx.notify();
    }

    /// The connection is up: what was agreed holds for this computer and this certificate from now on.
    pub(super) fn remember_agreement(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.shares.file.clone() else {
            return;
        };
        if let Some(a) = self.shares.to_remember.take() {
            cx.background_executor()
                .spawn(async move {
                    // Not written: the next tab asks again, nothing worse.
                    let _ = approvals::remember(&file, &a);
                })
                .detach();
        } else if std::mem::take(&mut self.shares.known) && self.saved {
            // No question, because more was agreed before: the rest goes (review R2 M2).
            let id = self.entry.id.clone();
            let list = rdp_shares::listed(&self.shares.wanted);
            cx.background_executor()
                .spawn(async move {
                    if let Err(e) = approvals::narrow(&file, &id, &list) {
                        eprintln!("myxterm: an agreement about folders can't be shortened: {e}"); // l10n: not-ui stderr log
                    }
                })
                .detach();
        }
    }

    pub(super) fn folders_event(&mut self, state: FolderState) {
        let Some(live) = &mut self.shares.live else {
            return;
        };
        // "Stopped" by the person stays, whatever the helper says after it.
        if live.state == FolderState::Stopped {
            return;
        }
        if matches!(state, FolderState::Broken | FolderState::Stopped) {
            live.folders.stop();
        }
        live.state = state;
    }

    /// The tab menu's "Stop sharing folders" and the strip's "Stop" show.
    pub(crate) fn sharing(&self) -> bool {
        matches!(self.phase, Phase::Connected) && self.shares.sharing()
    }

    /// Stops the sharing for this tab, at once: this computer answers no request any more, then the server is told.
    /// While the remote computer is writing a file a second press is needed.
    pub(crate) fn stop_sharing(&mut self, cx: &mut Context<Self>) {
        if !self.sharing() {
            return;
        }
        let Some(live) = &mut self.shares.live else {
            return;
        };
        let armed = self.shares.armed.take();
        if live.folders.writing() && !armed.is_some_and(|t| t.elapsed() <= ARMED) {
            self.shares.armed = Some(Instant::now());
            self.notice = Some((
                tr!(
                    safety,
                    "The remote computer is writing a file to a shared folder. Press Stop again within {secs} s to stop anyway; that file stays incomplete.",
                    secs = ARMED.as_secs()
                ),
                false,
            ));
            cx.notify();
            return;
        }
        let running = live.folders.stop();
        live.state = FolderState::Stopped;
        self.shares.off = true;
        self.notice = running.then(|| {
            (
                tr!(
                    safety,
                    "Sharing stopped. One change was being made at that moment and may still have been completed."
                )
                .into(),
                false,
            )
        });
        #[cfg(test)]
        self.sent_for_test
            .push(format!("{:?}", Command::StopFolders));
        self.shares.stop_unsent = true;
        if self.flush_outbox() {
            let _ = self.drain.unbounded_send(());
        }
        cx.notify();
    }

    /// The strip's mark: a redirect that is on is always shown.
    pub(super) fn shares_mark(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !matches!(self.phase, Phase::Connected) || self.shares.wanted.is_empty() {
            return None;
        }
        let live = self.shares.live.as_ref();
        if let Some(l) = live.filter(|_| self.shares.sharing()) {
            let label = tr!(
                "{what} · Stop",
                what = rdp_shares::strip_text(&l.list, l.state)
            );
            return Some(
                strip_button("rdp-shares", label)
                    .debug_selector(|| "rdp-shares".into())
                    .tooltip(crate::files_panel::tip(rdp_shares::tip_text(l), &[]))
                    .on_click(cx.listener(|this, _, _, cx| this.stop_sharing(cx)))
                    .into_any_element(),
            );
        }
        let (label, why) = match live.and_then(|l| rdp_shares::ended_text(l.state)) {
            Some(t) => t,
            None if self.shares.off => (
                tr!("Folders not shared"),
                tr!(
                    "No folder of this computer is shared in this tab. Open the session again to share."
                ),
            ),
            None => return None,
        };
        Some(
            crate::workspace::plate(label.into(), color::TEXT_TERTIARY, false)
                .id("rdp-shares-off")
                .debug_selector(|| "rdp-shares-off".into())
                .tooltip(crate::files_panel::tip(why, &[]))
                .into_any_element(),
        )
    }

    /// "Share folders with {host}?" No default button: Enter does nothing here (UI_SPEC §5).
    pub(super) fn share_card(&self, dial: &Dial, cx: &mut Context<Self>) -> gpui::Div {
        let lines = dial.ready.lines();
        let count = rdp_shares::count_text(&lines);
        let mut list = div().flex().flex_col().gap_1();
        for l in lines {
            list = list
                .child(Self::note(l.name, color::TEXT))
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(l.path),
                )
                .children(l.note.map(|t| Self::note(t, color::WARN)));
        }
        let button =
            |id, text: &'static str| crate::workspace::Workspace::button(id, "", text, false);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::note(
                tr!(
                    safety,
                    "The remote computer will be able to read these folders, and to change and delete files where it says so:"
                ),
                color::TEXT_SECONDARY,
            ))
            .child(
                Self::note(count, color::TEXT).debug_selector(|| "rdp-share-count".into()),
            )
            .child(
                crate::page_scroll::block("rdp-share-list-bar", div().w_full().min_h_0().flex().flex_col(), div()
                    .id("rdp-share-list")
                    .debug_selector(|| "rdp-share-list".into())
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .child(list)),
            )
            .when(self.prod, |d| {
                d.child(Self::note(
                    tr!(
                        safety,
                        "PROD: {address} is a production host.",
                        address = self.address()
                    ),
                    color::PROD_TEXT,
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button("rdp-share-no", tr!(safety, "Connect without sharing"))
                            .debug_selector(|| "rdp-share-no".into())
                            .on_click(cx.listener(|this, _, _, cx| this.answer_share(false, cx))),
                    )
                    .child(
                        button("rdp-share-yes", tr!(safety, "Connect and share"))
                            .debug_selector(|| "rdp-share-yes".into())
                            .on_click(cx.listener(|this, _, _, cx| this.answer_share(true, cx))),
                    )
                    .child(
                        button(
                            "rdp-share-cancel",
                            tr!(button, ctx = "card button", "Cancel"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            );
        self.card_frame(
            tr!(safety, "Share folders with {host}?", host = self.address()),
            body,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::pane_ui_tests::{connected, sent};
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use myxterm_rdp::folders::{Op, Open, Request};
    use myxterm_rdp_folders::Spec;
    use myxterm_remote_display::side::Side as _;

    type Tab = Entity<RdpView>;

    /// A tab whose session shares `folders`. The engine doesn't exist: a "Dial" is all that is left of a connection.
    fn press_connect(tab: &Tab, folders: &[(&std::path::Path, bool)], cx: &mut VisualTestContext) {
        let wanted: Vec<Spec> = (folders.iter())
            .map(|(p, changes)| Spec {
                path: p.to_path_buf(),
                changes: *changes,
            })
            .collect();
        cx.update(|_, cx| {
            tab.update(cx, |v, cx| {
                v.phase = Phase::Card;
                v.shares.wanted = wanted;
                v.open_folders(PathBuf::from("/nowhere/engine"), request(), cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
    }

    fn request() -> ConnectRequest {
        ConnectRequest {
            relayed: false,
            address_host: "192.0.2.10".into(),
            address_port: RDP_PORT,
            server_name: "192.0.2.10".into(),
            width: 1280,
            height: 720,
            scale: 100,
            policy: NlaPolicy::Require,
            pin: None,
            username: "lab".into(),
            domain: String::new(),
            legacy_graphics: false,
            clipboard: ClipboardMode::Off,
            sound: SoundMode::Off,
            keyboard_layout: myxterm_rdp::layout::US,
            gateway: None,
            folders: Vec::new(),
        }
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(id).expect("the button").center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn asks(tab: &Tab, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| matches!(tab.read(cx).phase, Phase::Share(_)))
    }

    /// R1 M4: a session that comes with a shared folder (a hand-written sessions file) starts nothing before the
    /// person said yes here; "without sharing" shares nothing for the life of the tab; a second tab isn't asked again.
    #[gpui::test]
    fn a_sessions_file_alone_shares_nothing(cx: &mut TestAppContext) {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        cx.executor().allow_parking();
        let dir = rdp_shares::tests::ordinary_dir();
        let work = dir.path().join("Work");
        std::fs::create_dir(&work).unwrap();
        let file = dir.path().join("agreed.txt");
        let (tab, _, cx) = connected(cx);
        cx.update(|_, cx| tab.update(cx, |v, _| v.shares.file = Some(file.clone())));

        press_connect(&tab, &[(&work, true)], cx);
        assert!(asks(&tab, cx));
        assert!(sent(&tab, cx).is_empty(), "nothing was started");
        // Enter is no answer.
        cx.simulate_keystrokes("enter");
        assert!(asks(&tab, cx));
        cx.simulate_keystrokes("escape");
        cx.update(|_, cx| assert!(matches!(tab.read(cx).phase, Phase::Card)));
        assert!(sent(&tab, cx).is_empty());

        press_connect(&tab, &[(&work, true)], cx);
        click("rdp-share-no", cx);
        assert_eq!(sent(&tab, cx), ["Dial(share: false)"]);
        press_connect(&tab, &[(&work, true)], cx);
        assert_eq!(
            sent(&tab, cx),
            ["Dial(share: false)"],
            "and not asked again"
        );
        assert!(!file.exists());

        // Another tab: yes. It is written down when the desktop is up, not before.
        cx.update(|_, cx| tab.update(cx, |v, _| v.shares.off = false));
        press_connect(&tab, &[(&work, true)], cx);
        let agreement = cx.update(|_, cx| {
            tab.update(cx, |v, cx| {
                v.answer_share(true, cx);
                assert!(v.shares.live.is_none(), "the engine isn't there");
                v.shares.to_remember.is_none() && !file.exists()
            })
        });
        assert!(agreement);
        assert_eq!(sent(&tab, cx), ["Dial(share: true)"]);
        let real = std::fs::canonicalize(&work).unwrap();
        cx.update(|_, cx| {
            tab.update(cx, |v, cx| {
                v.shares.to_remember = Some(Agreement {
                    session: "s-lab".into(),
                    host: "192.0.2.10".into(),
                    port: RDP_PORT,
                    pin: None,
                    folders: vec![approvals::Agreed {
                        real: real.to_string_lossy().into_owned(),
                        written: work.to_string_lossy().into_owned(),
                        changes: false,
                    }],
                });
                v.remember_agreement(cx);
            })
        });
        cx.run_until_parked();
        assert!(file.exists());

        // The next tab: read only is agreed, changes are not, and PROD asks anyway.
        let next = |tab: &Tab, changes: bool, prod: bool, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                tab.update(cx, |v, _| {
                    v.shares = rdp_shares::Shares::new(&[]);
                    v.shares.file = Some(file.clone());
                    v.prod = prod;
                })
            });
            press_connect(tab, &[(&work, changes)], cx);
            (asks(tab, cx), sent(tab, cx))
        };
        let shared = vec!["Dial(share: true)".to_string()];
        assert_eq!(next(&tab, false, false, cx), (false, shared));
        assert_eq!(next(&tab, true, false, cx), (true, vec![]));
        assert_eq!(next(&tab, false, true, cx), (true, vec![]));
    }

    /// R2 M2: a tab that connects without a question with less than was agreed leaves only that agreed; asking for the old
    /// rights again is a question again.
    #[gpui::test]
    fn less_than_agreed_becomes_the_agreement(cx: &mut TestAppContext) {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        cx.executor().allow_parking();
        let dir = rdp_shares::tests::ordinary_dir();
        let work = dir.path().join("Work");
        std::fs::create_dir(&work).unwrap();
        let file = dir.path().join("agreed.txt");
        let (tab, _, cx) = connected(cx);
        let mut open = |changes: bool, yes: bool| {
            cx.update(|_, cx| {
                tab.update(cx, |v, _| {
                    v.saved = true;
                    v.shares = rdp_shares::Shares::new(&[]);
                    v.shares.file = Some(file.clone());
                })
            });
            press_connect(&tab, &[(&work, changes)], cx);
            let asked = asks(&tab, cx);
            // The engine isn't there, so the end of the attempt has cleared what the tab would have remembered.
            cx.update(|_, cx| {
                tab.update(cx, |v, cx| {
                    let known = approvals::agreed(&file, &agreement(v, &work, changes));
                    if asked && yes {
                        v.answer_share(true, cx);
                        v.shares.to_remember = Some(agreement(v, &work, changes));
                    } else {
                        v.shares.known = known;
                    }
                    if !asked || yes {
                        v.remember_agreement(cx);
                    }
                })
            });
            cx.run_until_parked();
            asked
        };
        assert!(open(true, true));
        assert!(!open(true, false), "agreed");
        assert!(!open(false, false), "less is no question");
        assert!(open(true, false), "the old rights are one again");
        assert!(!open(false, false));
    }

    fn agreement(v: &RdpView, work: &std::path::Path, changes: bool) -> Agreement {
        let spec = Spec {
            path: work.to_path_buf(),
            changes,
        };
        Agreement {
            session: v.entry.id.clone(),
            host: v.host.clone(),
            port: v.port,
            pin: None,
            folders: Ready::open(&[spec], |_| false).list(),
        }
    }

    /// R2 S4: a network path isn't opened before the answer (opening it signs in there); then it is. Here there is no such
    /// path, so having tried shows as "not found".
    #[gpui::test]
    fn a_network_folder_waits_for_the_answer(cx: &mut TestAppContext) {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        cx.executor().allow_parking();
        let (tab, _, cx) = connected(cx);
        cx.update(|_, cx| tab.update(cx, |v, _| v.shares.as_windows = true));
        let path = std::path::Path::new(r"\\192.0.2.1\x\Plans");
        press_connect(&tab, &[(path, true)], cx);
        assert!(asks(&tab, cx));
        cx.update(|_, cx| {
            let v = tab.read(cx);
            let Phase::Share(d) = &v.phase else { panic!() };
            assert_eq!((d.ready.held.len(), d.ready.failed.len()), (1, 0));
            assert!(v.notice.is_none());
        });
        cx.update(|_, cx| tab.update(cx, |v, cx| v.answer_share(true, cx)));
        cx.run_until_parked();
        assert_eq!(sent(&tab, cx), ["Dial(share: false)"]);
        assert!(
            cx.update(|_, cx| tab.read(cx).notice.is_some()),
            "tried now"
        );
    }

    /// What the held-back folder turns out to be decides whether the yes was enough.
    #[test]
    fn a_yes_covers_what_the_question_said() {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        let dir = rdp_shares::tests::ordinary_dir();
        let specs: Vec<Spec> = ["A", "B"]
            .map(|n| {
                let path = dir.path().join(n);
                std::fs::create_dir(&path).unwrap();
                Spec {
                    path,
                    changes: false,
                }
            })
            .into();
        let asked = Ready::open(&specs, |s| s.path.ends_with("B"));
        let all = Ready::open(&specs, |_| false);
        assert!(all.as_asked(&asked));
        assert!(
            !all.as_asked(&Ready::open(&specs[..1], |_| false)),
            "one more"
        );
        let home = Spec {
            path: crate::platform::home_dir().expect("home"),
            changes: false,
        };
        let asked = Ready::open(std::slice::from_ref(&home), |_| true);
        assert!(!Ready::open(&[home], |_| false).as_asked(&asked), "wide");
    }

    /// R2 S7: the count is above the list, which has an edge.
    #[gpui::test]
    fn the_question_counts_its_folders_above_the_list(cx: &mut TestAppContext) {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        cx.executor().allow_parking();
        let dir = rdp_shares::tests::ordinary_dir();
        let (tab, _, cx) = connected(cx);
        let paths: Vec<PathBuf> = (0..8).map(|i| dir.path().join(format!("F{i}"))).collect();
        for p in &paths {
            std::fs::create_dir(p).unwrap();
        }
        let list: Vec<_> = paths
            .iter()
            .map(|p| (p.as_path(), p.ends_with("F7")))
            .collect();
        press_connect(&tab, &list, cx);
        let count = cx.debug_bounds("rdp-share-count").expect("the count");
        let list = cx.debug_bounds("rdp-share-list").expect("the list");
        assert!(count.size.height > px(0.0) && count.bottom() <= list.top());
    }

    /// A folder that isn't there is said, and the desktop connects without it.
    #[gpui::test]
    fn a_missing_folder_is_said_and_nothing_else_stops(cx: &mut TestAppContext) {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        cx.executor().allow_parking();
        let dir = rdp_shares::tests::ordinary_dir();
        let (tab, _, cx) = connected(cx);
        press_connect(&tab, &[(&dir.path().join("Reports"), false)], cx);
        assert_eq!(sent(&tab, cx), ["Dial(share: false)"]);
        let notice = cx.update(|_, cx| tab.read(cx).notice.clone());
        assert_eq!(notice, Some(("Folder not found: Reports".into(), true)));
    }

    /// Disconnect while the folders are opened ends the attempt; an answer that comes later starts nothing.
    #[gpui::test]
    fn disconnect_while_the_folders_open_stays_disconnected(cx: &mut TestAppContext) {
        let dir = rdp_shares::tests::ordinary_dir();
        let (tab, _, cx) = connected(cx);
        cx.update(|_, cx| {
            tab.update(cx, |v, cx| {
                v.phase = Phase::Card;
                v.shares.wanted = vec![Spec {
                    path: dir.path().to_path_buf(),
                    changes: false,
                }];
                v.open_folders(PathBuf::from("/nowhere/engine"), request(), cx);
                assert!(v.is_live());
                v.disconnect(cx);
            })
        });
        cx.run_until_parked();
        assert!(sent(&tab, cx).is_empty());
        cx.update(|_, cx| assert!(matches!(tab.read(cx).phase, Phase::Ended { .. })));
    }

    fn live(tab: &Tab, dir: &std::path::Path, cx: &mut VisualTestContext) -> Arc<Folders> {
        let spec = Spec {
            path: dir.to_path_buf(),
            changes: true,
        };
        let ready = Ready::open(&[spec], |_| false);
        let folders = Arc::new(Folders::new(ready.opened));
        cx.update(|_, cx| {
            tab.update(cx, |v, cx| {
                v.shares.wanted = vec![Spec {
                    path: dir.to_path_buf(),
                    changes: true,
                }];
                v.shares.off = false;
                v.shares.live = Some(Live {
                    folders: folders.clone(),
                    list: vec![("Work".into(), true)],
                    state: FolderState::Shared,
                });
                cx.notify();
            })
        });
        cx.run_until_parked();
        folders
    }

    /// The server asks for something, straight at the service.
    fn ask(folders: &Folders, id: u32, op: Op) {
        let done = Instant::now() + Duration::from_secs(20);
        for f in myxterm_rdp::folders::encode(&Request { id, share: 0, op }) {
            folders.event(f[4], &f[5..]).unwrap();
        }
        while folders.take().is_none() {
            assert!(Instant::now() < done, "no answer");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The strip says that folders are shared; one press stops it at once, while a file is being written a second one is
    /// needed; it stays off in this tab, whatever the helper says and over a reconnect.
    #[gpui::test]
    fn sharing_shows_in_the_strip_and_stops_for_the_tab(cx: &mut TestAppContext) {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        let dir = rdp_shares::tests::ordinary_dir();
        let (tab, _, cx) = connected(cx);
        assert!(cx.debug_bounds("rdp-shares").is_none());
        assert!(!cx.update(|_, cx| tab.read(cx).sharing()));
        cx.update(|_, cx| tab.update(cx, |v, cx| v.stop_sharing(cx)));
        assert!(sent(&tab, cx).is_empty());

        let folders = live(&tab, dir.path(), cx);
        assert!(cx.update(|_, cx| tab.read(cx).sharing()));
        ask(
            &folders,
            1,
            Op::Open(Open {
                path: "\\half.bin".into(),
                access: 0x4000_0000,
                disposition: 2,
                options: 0,
            }),
        );
        ask(
            &folders,
            2,
            Op::Write {
                file: 1,
                offset: 0,
                data: vec![1; 10],
            },
        );
        assert!(folders.writing());
        click("rdp-shares", cx);
        assert!(sent(&tab, cx).is_empty(), "asks for a second press");
        assert!(cx.update(|_, cx| tab.read(cx).sharing()));
        click("rdp-shares", cx);
        assert_eq!(sent(&tab, cx), ["StopFolders"]);
        assert!(!cx.update(|_, cx| tab.read(cx).sharing()));
        assert!(cx.debug_bounds("rdp-shares").is_none());
        assert!(cx.debug_bounds("rdp-shares-off").is_some());
        cx.update(|_, cx| {
            tab.update(cx, |v, _| {
                v.folders_event(FolderState::Shared);
                assert!(!v.sharing(), "the helper doesn't switch it on again");
                assert!(v.shares.off && matches!(v.phase, Phase::Connected));
            })
        });
        press_connect(&tab, &[(dir.path(), true)], cx);
        assert_eq!(sent(&tab, cx), ["Dial(share: false)"]);

        // An error in the channel: this side closes too, the desktop stays.
        cx.update(|_, cx| tab.update(cx, |v, _| v.connected_for_test(1280, 720)));
        live(&tab, dir.path(), cx);
        cx.update(|_, cx| {
            tab.update(cx, |v, cx| {
                v.folders_event(FolderState::Broken);
                assert!(!v.sharing() && matches!(v.phase, Phase::Connected));
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("rdp-shares-off").is_some());
    }
}
