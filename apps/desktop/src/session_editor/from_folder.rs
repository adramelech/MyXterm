//! What the session's folder has for signing in (SESS-002), as the editor shows it under "Sign in with" and "Become root",
//! and the login a new session starts with. The folder is the one in the form now, not the saved one.

use super::*;
use crate::workspace::folder_login::{Logins, folder_name};
use myxterm_sessions::{BecomeRoot, FolderSignIn, SignInWith, folder_says};

/// The row of the list for the folder's own value; no login has this id.
pub(super) const ROW: &str = "\u{1}folder";

#[derive(Default)]
pub(super) struct FromFolder {
    pub(super) sign_ins: Vec<(Vec<String>, FolderSignIn)>,
    /// Settings, "Login for new sessions": only of a session that is made here.
    pub(super) start: Option<String>,
    /// Something was chosen under "Sign in with": the start value no longer changes by itself.
    pub(super) touched: bool,
    /// The session's own answer although it names nothing (`[session.own]`).
    pub(super) own_sign_in: bool,
    pub(super) own_root: bool,
    /// The logins' names, for what is drawn.
    pub(super) logins: Logins,
}

/// What [`SessionEditor::agrees`] says was on screen.
pub(crate) type Shown = (Option<String>, Option<BecomeRoot>);

impl SessionEditor {
    /// The folders' settings, and the login for a new session (`None` for one that exists already or was filled in).
    pub fn set_folder_sign_ins(
        &mut self,
        sign_ins: Vec<(Vec<String>, FolderSignIn)>,
        start: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.from_folder.sign_ins = sign_ins;
        self.from_folder.start = start;
        self.from_folder.logins = Logins::read();
        let folder = self.folder.clone();
        let sub = cx.subscribe(&folder, |this: &mut Self, _, _: &InputEvent, cx| {
            this.start_login(cx);
            cx.notify();
        });
        self._subs.push(sub);
        self.start_login(cx);
    }

    /// A saved login was added, renamed or deleted.
    pub(crate) fn logins_changed(&mut self, cx: &mut Context<Self>) {
        self.from_folder.logins = Logins::read();
        cx.notify();
    }

    /// The start value of a new session, until something is chosen: the folder's own sign-in comes first.
    pub(super) fn start_login(&mut self, cx: &mut Context<Self>) {
        if self.from_folder.start.is_none() || self.from_folder.touched {
            return;
        }
        let fits = matches!(self.kind, Kind::Ssh | Kind::Rdp) && self.folder_with(cx).is_none();
        let login = self.from_folder.start.clone().filter(|_| fits);
        if self.credential != login {
            self.credential = login;
            self.read_key_name(cx);
        }
    }

    pub(super) fn folder_path(&self, cx: &App) -> Vec<String> {
        path_of(&self.text(&self.folder, cx))
    }

    /// The nearest folder with a sign-in, and what it is.
    pub(super) fn folder_with(&self, cx: &App) -> Option<(Vec<String>, SignInWith)> {
        if !matches!(self.kind, Kind::Ssh | Kind::Rdp) || self.from_folder.sign_ins.is_empty() {
            return None;
        }
        let path = self.folder_path(cx);
        let (with, _) = folder_says(&self.from_folder.sign_ins, &path);
        with.map(|(p, v)| (p.to_vec(), v.clone()))
    }

    pub(super) fn folder_root(&self, cx: &App) -> Option<(Vec<String>, BecomeRoot)> {
        if self.kind != Kind::Ssh || self.from_folder.sign_ins.is_empty() {
            return None;
        }
        let path = self.folder_path(cx);
        let (_, root) = folder_says(&self.from_folder.sign_ins, &path);
        root.map(|(p, v)| (p.to_vec(), *v))
    }

    /// Whether the form names a sign-in of its own, so that the folder's isn't used.
    pub(super) fn own_sign_in(&self, cx: &App) -> bool {
        let named = |f: &Entity<TextInput>| !self.text(f, cx).trim().is_empty();
        let ssh = self.kind == Kind::Ssh;
        self.credential.is_some()
            || self.from_folder.own_sign_in
            || (ssh && (self.ask_sign_in || named(&self.key) || named(&self.certificate)))
            || (self.kind == Kind::Rdp && self.blank_password)
    }

    fn own_root(&self, cx: &App) -> bool {
        self.from_folder.own_root || !self.text(&self.remote_cmd, cx).trim().is_empty()
    }

    /// The folder's login, when the session takes it.
    pub(super) fn login_from_folder(&self, cx: &App) -> Option<String> {
        if self.own_sign_in(cx) || self.shares_password() {
            return None;
        }
        match self.folder_with(cx)? {
            (_, SignInWith::Login(id)) => Some(id),
            _ => None,
        }
    }

    /// The Remote Desktop Gateway gets the computer's password as well: no login comes from a folder.
    fn shares_password(&self) -> bool {
        self.kind == Kind::Rdp && self.gateway.on && self.gateway.same_user
    }

    fn value_name(&self, with: &SignInWith) -> String {
        match with {
            SignInWith::Keys => self.no_login(Button::SignIn).to_owned(),
            SignInWith::Login(id) => self.from_folder.logins.or_deleted(id),
        }
    }

    /// "From folder "DC-East": ops", for the button and the list.
    pub(super) fn folder_label(&self, cx: &App) -> Option<String> {
        let (path, with) = self.folder_with(cx)?;
        Some(tr!(
            "From folder \u{201c}{folder}\u{201d}: {login}",
            folder = folder_name(&path),
            login = self.value_name(&with)
        ))
    }

    /// "Use the folder's" is offered: the folder has something and the session goes its own way.
    pub(super) fn may_use_folders(&self, cx: &App) -> bool {
        self.folder_with(cx).is_some() && self.own_sign_in(cx)
    }

    /// Everything of its own goes, so that the folder's value counts. Nothing is saved before Save.
    pub(super) fn use_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_login(Button::SignIn, None, window, cx);
        self.from_folder.own_sign_in = false;
        self.ask_sign_in = false;
        self.blank_password = false;
        for f in [self.key.clone(), self.certificate.clone()] {
            f.update(cx, |f, cx| f.set_text("", cx));
        }
        cx.notify();
    }

    /// Under "Sign in with": what the folder has and whether it is used.
    pub(super) fn folder_line(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let (path, with) = self.folder_with(cx)?;
        let (folder, login) = (folder_name(&path), self.value_name(&with));
        let named = |f: &Entity<TextInput>| !self.text(f, cx).trim().is_empty();
        let own = self.own_sign_in(cx);
        let text = if own {
            if self.credential.is_none()
                && self.kind == Kind::Ssh
                && (named(&self.key) || named(&self.certificate))
            {
                tr!(
                    "This session has its own key file, so its folder's sign-in isn't used. Folder \u{201c}{folder}\u{201d} has: {login}",
                    folder = folder,
                    login = login
                )
            } else {
                tr!(
                    "This session's own. Folder \u{201c}{folder}\u{201d} has: {login}",
                    folder = folder,
                    login = login
                )
            }
        } else {
            match with {
                SignInWith::Login(_) if self.shares_password() => tr!(
                    "The folder's login isn't used here: this session gives its password to its Remote Desktop Gateway as well."
                )
                .to_owned(),
                SignInWith::Login(id) if self.from_folder.logins.name(&id).is_none() => tr!(
                    "The login of the folder \u{201c}{folder}\u{201d} no longer exists. Type the password.",
                    folder = folder
                ),
                SignInWith::Login(_) if self.is_prod_now() => {
                    tr!("PROD: MyXterm asks once more before the folder's login is used here.")
                        .to_owned()
                }
                SignInWith::Login(_) => {
                    tr!("Saving a new session, or another host, port or route, allows the folder's login for it.")
                        .to_owned()
                }
                SignInWith::Keys => return None,
            }
        };
        let button = own.then(|| {
            self.stop(
                Button::UseFolders.into(),
                Workspace::button(
                    "use-folders",
                    "folder",
                    tr!(ctx = "session editor", "Use the folder's"),
                    false,
                )
                .debug_selector(|| "use-folders".into()),
                cx,
            )
            .h(px(26.0))
            .on_click(cx.listener(|this, _, window, cx| this.use_folders(window, cx)))
        });
        Some(
            div()
                .debug_selector(|| "folder-line".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(text),
                )
                .children(button),
        )
    }

    fn is_prod_now(&self) -> bool {
        self.env
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    }

    /// The chip of "Become root" for the folder's value, whether it is on, and the folder's command.
    pub(super) fn root_chip(&self, cx: &App) -> Option<(String, bool)> {
        let (path, root) = self.folder_root(cx)?;
        let value = root
            .command()
            .unwrap_or(tr!(ctx = "no remote command", "No"));
        let label = tr!(
            "From folder \u{201c}{folder}\u{201d}: {login}",
            folder = folder_name(&path),
            login = value
        );
        Some((label, !self.own_root(cx)))
    }

    /// What a Save of `new` agrees to for its folder, as the form showed it (review R1 S2): only for a session that is new
    /// or whose sign-in or way was changed here, and never for PROD, which asks in its own pane.
    pub(crate) fn agrees(&self, new: &Entry, cx: &App) -> Option<Shown> {
        if new.is_prod() || !(self.is_new || way(&self.base) != way(new)) {
            return None;
        }
        let login =
            (self.login_from_folder(cx)).filter(|id| self.from_folder.logins.name(id).is_some());
        let root = (self.folder_root(cx))
            .filter(|(_, r)| !self.own_root(cx) && r.command().is_some())
            .map(|(_, r)| r);
        (login.is_some() || root.is_some()).then_some((login, root))
    }
}

/// The folder a typed text names.
pub(super) fn path_of(text: &str) -> Vec<String> {
    text.split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Everything about where a session leads and what signs it in: a change of it was made with the form in view.
fn way(e: &Entry) -> impl PartialEq + use<> {
    let text = |s: &Option<String>| s.clone().unwrap_or_default();
    let ssh = &e.ssh;
    let place = (
        e.kind,
        e.host.clone(),
        e.port,
        text(&e.user),
        text(&e.jump),
        ssh.engine(),
        ssh.proxy.clone(),
        ssh.proxy_command.clone(),
        e.desktop.tunnel_via.clone(),
        e.desktop.gateway.clone(),
    );
    let signs = (
        e.folder.clone(),
        e.credential.clone(),
        e.own,
        text(&e.identity_file),
        text(&ssh.certificate_file),
        ssh.ask_sign_in,
        e.desktop.blank_password,
        text(&ssh.remote_command),
    );
    (place, signs)
}

#[cfg(test)]
impl SessionEditor {
    /// What the button of "Sign in with" says.
    pub(crate) fn login_label_for_test(&self, cx: &App) -> String {
        self.login_label(Button::SignIn, cx)
    }

    pub(crate) fn save_for_test(&mut self, cx: &mut Context<Self>) {
        self.save(false, cx);
    }

    pub(crate) fn pick_login_for_test(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pick_login(Button::SignIn, id, window, cx);
    }

    pub(crate) fn folder_for_edit(&mut self, folder: &str, cx: &mut Context<Self>) {
        self.folder.update(cx, |f, cx| f.set_text(folder, cx));
    }

    pub(crate) fn host_for_test(&mut self, host: &str, cx: &mut Context<Self>) {
        self.host.update(cx, |f, cx| f.set_text(host, cx));
    }

    pub(crate) fn port_for_test(&mut self, port: &str, cx: &mut Context<Self>) {
        self.port.update(cx, |f, cx| f.set_text(port, cx));
    }

    pub(crate) fn notes_for_test(&mut self, notes: &str, cx: &mut Context<Self>) {
        self.notes.update(cx, |f, cx| f.set_text(notes, cx));
    }
}
