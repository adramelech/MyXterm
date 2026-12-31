//! Another server in the left half of a Commander, in place of this computer (SFTP-112). Each half is bound to a
//! connection the user chose by its name, and shows whose files it has; nothing here connects or signs in: the
//! connections are those of other open tabs. Files go from one to the other through this computer's memory
//! (`myxterm_files::Files::copy_from`). A child of `commander.rs`.

use super::*;

/// The server in the left half.
pub(super) struct Guest {
    pub fc: Entity<FileConn>,
    /// The tab the connection belongs to; gone: it was closed.
    source: WeakEntity<TerminalView>,
    title: String,
    /// That tab has a Files panel, which offers to upload what was edited elsewhere.
    files: bool,
    pub conn: Conn,
    pub label: String,
    pub environment: Option<String>,
    home: String,
    /// The folder of this computer that was here, and the number of its last listing.
    back: (String, u64),
    _subs: [Subscription; 2],
}

/// The server in one of the halves.
pub(super) struct Server<'a> {
    pub fc: &'a Entity<FileConn>,
    pub conn: &'a Conn,
    pub label: &'a str,
    pub env: Option<&'a str>,
    pub home: &'a str,
    /// The tab whose Files panel offers to upload edited copies.
    pub tab: Option<&'a str>,
    pub alive: bool,
}

pub(super) fn no_move() -> &'static str {
    tr!(
        "Moving from server to server isn't offered: copy, look at the result, then delete the originals."
    )
}

impl CommanderView {
    /// The server in half `side`; `None`: this computer.
    pub(super) fn server(&self, side: Side) -> Option<Server<'_>> {
        match side {
            Side::Local => self.guest.as_ref().map(|g| Server {
                fc: &g.fc,
                conn: &g.conn,
                label: &g.label,
                env: g.environment.as_deref(),
                home: &g.home,
                tab: g.files.then_some(g.title.as_str()),
                alive: g.source.upgrade().is_some(),
            }),
            Side::Remote => Some(Server {
                fc: &self.fc,
                conn: &self.conn,
                label: &self.label,
                env: self.environment.as_deref(),
                home: &self.home,
                tab: self.source.is_some().then_some(self.source_title.as_str()),
                alive: self.source_alive(),
            }),
        }
    }

    pub(super) fn is_here(&self, side: Side) -> bool {
        side == Side::Local && self.guest.is_none()
    }

    /// This computer, or a server whose files answer.
    pub(super) fn is_open(&self, side: Side) -> bool {
        self.server(side).is_none_or(|s| *s.conn == Conn::Ready)
    }

    pub(super) fn label_of(&self, side: Side) -> &str {
        self.server(side).map_or(this_computer(), |s| s.label)
    }

    pub(super) fn env_of(&self, side: Side) -> Option<&str> {
        self.server(side).and_then(|s| s.env)
    }

    pub(super) fn prod_of(&self, side: Side) -> bool {
        self.env_of(side).is_some_and(myxterm_sessions::is_prod_env)
    }

    /// Enter on the file `path` of half `side`.
    pub(super) fn is_a_file(&self, side: Side, path: &str) -> String {
        let to = side.other();
        match self.is_here(to) {
            true => tr!(
                "{name} is a file. F5 copies it to this computer.",
                name = display_name(path)
            ),
            false => tr!(
                "{name} is a file. F5 copies it to {host}.",
                name = display_name(path),
                host = self.label_of(to)
            ),
        }
    }

    // ---- Choosing it ----

    /// The connection in the left half, if it isn't this computer.
    pub(crate) fn guest(&self) -> Option<&Entity<FileConn>> {
        self.guest.as_ref().map(|g| &g.fc)
    }

    /// Whether one of the halves shows files over `c`.
    pub(crate) fn uses(&self, c: &Entity<FileConn>) -> bool {
        self.fc == *c || self.guest() == Some(c)
    }

    /// Asks which server the left half shows.
    pub(super) fn pick_server(&mut self, cx: &mut Context<Self>) {
        if self.login.is_some() {
            self.notice = Some(tr!("Copying from server to server needs SFTP on both.").into());
        } else {
            cx.emit(CommanderEvent::PickServer);
        }
        cx.notify();
    }

    /// The left half shows the files of `fc`, the connection of `source` (a tab named `title`). `files`: the tab has a
    /// Files panel. The keyboard stays where it is.
    pub(crate) fn set_guest(
        &mut self,
        fc: Entity<FileConn>,
        source: WeakEntity<TerminalView>,
        title: String,
        files: bool,
        cx: &mut Context<Self>,
    ) {
        if fc == self.fc || self.login.is_some() || self.guest() == Some(&fc) {
            return;
        }
        let back = match self.guest.take() {
            Some(g) => g.back,
            None => (self.local.list.path.clone(), self.local.generation),
        };
        let subs = [
            cx.subscribe(&fc, |v: &mut CommanderView, _, ev: &ConnEvent, cx| {
                v.on_conn(Side::Local, ev, cx)
            }),
            cx.observe(&fc, |_, _, cx| cx.notify()),
        ];
        self.leave_left_half();
        // No listing asked for by anybody else is taken for this half's.
        self.local.generation = u64::MAX;
        self.guest = Some(Guest {
            label: fc.read(cx).label.clone(),
            fc,
            source,
            title,
            files,
            conn: Conn::Starting,
            environment: None,
            home: String::new(),
            back,
            _subs: subs,
        });
        self.sync_guest(cx);
        cx.notify();
    }

    /// The left half shows this computer again. What is being copied goes on.
    pub(crate) fn show_this_computer(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.guest.take() else { return };
        self.leave_left_half();
        self.queue_of = Side::Remote;
        let (path, generation) = g.back;
        // Later than everything that was asked for before.
        self.local.generation = generation;
        self.local.list.roots_lead_up = self.drives.is_some();
        match path.is_empty() {
            true if self.store => {}
            true => {
                let home = local::home().unwrap_or_else(|| PathBuf::from("/"));
                self.list_local(home.display().to_string(), None, cx);
            }
            false => self.list_local(path, None, cx),
        }
        cx.notify();
    }

    /// Nothing of what was in the left half stays on screen or can still be answered.
    fn leave_left_half(&mut self) {
        let mut list = FileList::new();
        list.cursor_on_open = true;
        let p = &mut self.local;
        p.list = list;
        (p.loading, p.error, p.note, p.reselect) = (false, None, None, None);
        self.card = None;
        self.edit = None;
        self.notice = None;
    }

    /// The state of the left half's connection changed.
    pub(super) fn sync_guest(&mut self, cx: &mut Context<Self>) {
        let Some(g) = &mut self.guest else { return };
        let was_ready = g.conn == Conn::Ready;
        {
            let f = g.fc.read(cx);
            g.conn = f.conn.clone();
            g.home = f.home.clone();
            g.environment = f.environment.clone();
            g.label = f.label.clone();
        }
        let (ready, home) = (g.conn == Conn::Ready, g.home.clone());
        if ready && !was_ready {
            let path = self.local.list.path.clone();
            let start = if path.is_empty() { home } else { path };
            self.list_server(Side::Local, start, None, cx);
        } else if !ready {
            self.local.loading = false;
            let ours = |e: &Endpoint| e.side == Side::Local;
            if (self.card.as_ref())
                .is_some_and(|c| ours(&c.from) || c.to.as_ref().is_some_and(ours))
            {
                self.card = None; // nothing can run on a connection that is gone
            }
        }
    }

    // ---- Copying ----

    /// Why files can't go from one half to the other, when both are servers.
    pub(super) fn no_copy_between(&self, kind: OpKind, cx: &App) -> Option<String> {
        let g = self.guest.as_ref()?;
        if kind == OpKind::Move {
            return Some(no_move().into());
        }
        [&g.fc, &self.fc]
            .into_iter()
            .find_map(|fc| fc.read(cx).no_relay())
    }

    /// Runs `card`, a copy out of half `side` with connection `from` into the other one.
    pub(super) fn copy_between(
        &mut self,
        side: Side,
        from: Entity<FileConn>,
        card: &OpCard,
        cx: &mut Context<Self>,
    ) {
        let to = side.other();
        let (Some(target), Some(into)) = (&card.to, self.server(to).map(|s| s.fc.clone())) else {
            return;
        };
        let items = (card.items.iter())
            .filter_map(|e| {
                let size = if e.is_dir { 0 } else { e.size };
                Some((join_remote(&card.from.path, &e.name)?, e.name.clone(), size))
            })
            .collect();
        let dir = target.path.clone();
        match into.update(cx, |c, cx| c.copy_from(&from, items, dir, cx)) {
            Ok(()) => {
                self.queue_of = to;
                self.panel_mut(side).list.marked.clear();
            }
            Err(why) => self.notice = Some(why),
        }
    }

    // ---- Two queues ----

    /// The connection whose queue is shown: copies are in the one of the server they go to.
    pub(super) fn queue_fc(&self) -> &Entity<FileConn> {
        self.server(self.queue_of).map_or(&self.fc, |s| s.fc)
    }

    /// The connection whose question is shown.
    pub(super) fn asking(&self) -> &Entity<FileConn> {
        self.server(self.ask_of).map_or(&self.fc, |s| s.fc)
    }

    /// The oldest question about a file that exists already: the one on screen first, then the other server's.
    pub(super) fn question(&self, cx: &App) -> Option<(Side, u64)> {
        [self.ask_of, self.ask_of.other()]
            .into_iter()
            .find_map(|side| {
                let c = self.server(side)?.fc.read(cx).transfers.conflicts.first()?;
                Some((side, c.id))
            })
    }

    /// Before a draw: a server that copies is shown rather than one with nothing to do, unless the keyboard is there.
    pub(super) fn choose_queue(&mut self, window: &Window, cx: &App) {
        if self.guest.is_none() {
            self.queue_of = Side::Remote;
            return;
        }
        let busy =
            |side| (self.server(side)).is_some_and(|s| !s.fc.read(cx).transfers.active.is_empty());
        if !busy(self.queue_of)
            && busy(self.queue_of.other())
            && !self.queue_keys.focus.is_focused(window)
        {
            self.queue_of = self.queue_of.other();
        }
    }

    /// Whose queue it is, and the way to the other one.
    pub(super) fn queue_names(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        if self.guest.is_none() {
            return Vec::new();
        }
        let shown = div()
            .debug_selector(|| "cmd-queue-of".into())
            .text_size(px(11.0))
            .text_color(c(color::TEXT_SECONDARY))
            .child(tr!("to {server}", server = self.label_of(self.queue_of)));
        let mut out = vec![shown.into_any_element()];
        let other = self.queue_of.other();
        let has = (self.server(other)).is_some_and(|s| !s.fc.read(cx).transfers.is_empty());
        if has {
            let text = tr!("Show copies to {server}", server = self.label_of(other));
            out.push(
                strip_link("cmd-queue-other", text.into())
                    .debug_selector(|| "cmd-queue-other".into())
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.queue_of = other;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    // ---- Drawing ----

    /// The way to another server, at the end of the left header.
    pub(super) fn server_link(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        if self.login.is_some() {
            return Vec::new();
        }
        let text = match self.guest {
            Some(_) => tr!(ctx = "commander header", "Change…"),
            None => tr!("Another server…"),
        };
        vec![
            div().flex_1().min_w_0().into_any_element(),
            strip_link("cmd-server-pick", text.into())
                .debug_selector(|| "cmd-server-pick".into())
                .tooltip(tip(
                    tr!("Show another server here and copy from server to server"),
                    &["⇧", "F1"], // l10n: not-ui key caps
                ))
                .on_click(cx.listener(|v, _, _, cx| v.pick_server(cx)))
                .into_any_element(),
        ]
    }

    /// The left header of a server: never hidden, as on the right.
    pub(super) fn guest_identity(
        &self,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some((g, s)) = self.guest.as_ref().zip(self.server(Side::Local)) else {
            return Vec::new();
        };
        let mut out = vec![
            icon("server", 16.0, color::TEXT_SECONDARY).into_any_element(),
            div()
                .debug_selector(|| "cmd-guest".into())
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(theme::MONO_FONT)
                .text_size(px(size::UI_TEXT))
                .text_color(c(if active {
                    color::TEXT
                } else {
                    color::TEXT_SECONDARY
                }))
                .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(g.label.clone())
                .into_any_element(),
        ];
        out.extend((s.env).map(|env| env_plate(env, true).into_any_element()));
        out.push(plate("SFTP".into(), color::TEXT_TERTIARY, false).into_any_element());
        if g.conn != Conn::Ready {
            out.push(plate("DISCONNECTED".into(), color::WARN, false).into_any_element());
        }
        out.push(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_TERTIARY))
                .child(match s.alive {
                    true => tr!("via tab {title}", title = g.title),
                    false => tr!("its tab was closed").to_string(),
                })
                .into_any_element(),
        );
        out.extend(self.server_link(cx));
        out
    }

    /// What the left half says instead of a server's list: icon, title, lines.
    pub(super) fn guest_message(&self) -> Option<(&'static str, String, Vec<String>)> {
        let s = self.server(Side::Local)?;
        Some(match s.conn {
            Conn::Ready => return None,
            Conn::Starting | Conn::Waiting => (
                "server",
                tr!("Waiting for the terminal to sign in").into(),
                vec![
                    tr!("The Commander uses the same connection, so you won't be asked again.")
                        .into(),
                ],
            ),
            Conn::Scp(_) => (
                "info",
                tr!("SCP mode: no browsing").into(),
                vec![tr!("Copying from server to server needs SFTP on both.").into()],
            ),
            Conn::Asking(_) => ("server", String::new(), Vec::new()),
            Conn::Unavailable(why) | Conn::NoSftp(why) | Conn::Unsupported(why) => (
                "disconnected",
                tr!(ctx = "commander", "Disconnected").into(),
                vec![
                    why.clone(),
                    match s.alive {
                        true => tr!("Its files are here again when its tab is connected."),
                        false => tr!(
                            "Its tab was closed. The Commander never connects anywhere else on its own."
                        ),
                    }
                    .into(),
                ],
            ),
        })
    }
}

#[cfg(test)]
impl CommanderView {
    pub(crate) fn label_for_test(&self, side: Side) -> String {
        self.label_of(side).into()
    }

    pub(crate) fn card_text_for_test(&self) -> Option<String> {
        let card = self.card.as_ref()?;
        let t = op_text(card);
        Some(format!(
            "{}\n{}\n{:?}\n{}",
            t.headline, t.from, t.to, t.note
        ))
    }
}
