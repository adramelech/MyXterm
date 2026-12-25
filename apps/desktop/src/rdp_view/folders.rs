//! Shared folders in the tab (PROTO-107): opening them, the question before the first connection, the strip's mark and
//! "Stop". What may be shared without asking is decided in [`crate::rdp_shares`], file by file in `myxterm-rdp-folders`.

use super::*;
use crate::rdp_shares::{self, ARMED, Live, Ready};
use myxterm_rdp::proto::FolderState;
use myxterm_rdp_folders::Folders;
use myxterm_rdp_folders::approvals::{self, Agreement};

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
            host: self.host.clone(),
            port: self.port,
            pin: request.pin,
            folders: Vec::new(),
        };
        let open = cx.background_executor().spawn(async move {
            let ready = Ready::open(&specs);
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

    /// Starts the helper. Only what is in `ready` is shared.
    fn dial(
        &mut self,
        engine: PathBuf,
        mut request: ConnectRequest,
        ready: Ready,
        cx: &mut Context<Self>,
    ) {
        // The question may have stood there for an hour.
        match stored_pin(&self.host, self.port) {
            Ok(pin) if pin == request.pin => {}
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
                .with_sound(self.play_sound)
                .with_folders(share),
        );
        let wake = self.wake.clone();
        let wake = Box::new(move || {
            let _ = wake.unbounded_send(());
        });
        #[cfg(test)]
        self.sent_for_test.push(format!("Dial(share: {share})"));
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
            Client::spawn_beside(&engine, request, wake, folders)
        } else {
            Client::spawn(&engine, request, wake)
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
        let (Some(a), Some(file)) = (self.shares.to_remember.take(), self.shares.file.clone())
        else {
            return;
        };
        cx.background_executor()
            .spawn(async move {
                // Not written: the next tab asks again, nothing worse.
                let _ = approvals::remember(&file, &a);
            })
            .detach();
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
            let label = tr!("{what} · Stop", what = rdp_shares::strip_text(&l.list));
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
        let mut list = div().flex().flex_col().gap_1();
        for o in &dial.ready.opened {
            list = list
                .child(Self::note(
                    rdp_shares::line(&o.name, o.changes),
                    color::TEXT,
                ))
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(o.real.clone()),
                )
                .children(rdp_shares::place_text(o.place).map(|t| Self::note(t, color::WARN)));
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
                div()
                    .id("rdp-share-list")
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .child(list),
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
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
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
                    folders: vec![(real.to_string_lossy().into_owned(), false)],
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

    /// A folder that isn't there is said, and the desktop connects without it.
    #[gpui::test]
    fn a_missing_folder_is_said_and_nothing_else_stops(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (tab, _, cx) = connected(cx);
        press_connect(&tab, &[(&dir.path().join("Reports"), false)], cx);
        assert_eq!(sent(&tab, cx), ["Dial(share: false)"]);
        let notice = cx.update(|_, cx| tab.read(cx).notice.clone());
        assert_eq!(notice, Some(("Folder not found: Reports".into(), true)));
    }

    /// Disconnect while the folders are opened ends the attempt; an answer that comes later starts nothing.
    #[gpui::test]
    fn disconnect_while_the_folders_open_stays_disconnected(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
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
        let ready = Ready::open(&[Spec {
            path: dir.to_path_buf(),
            changes: true,
        }]);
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
        let dir = tempfile::tempdir().unwrap();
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
