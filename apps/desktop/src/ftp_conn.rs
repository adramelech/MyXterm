//! The connection of a files-only session (FTP and FTPS: PROTO-006, issue #474; S3: PROTO-007): the wiring between a
//! [`FileConn`] and [`myxterm_file_login`], which has the order of the questions, the pins, the consent and what is
//! held between them. A child of `file_conn.rs`, so everything above it (queue, history, questions, views) is the one
//! model every file connection has. Each question is a card in the remote panel (`ftp_card.rs`), never a dialog.
//!
//! Off PROD the FTP engine may sign in once more by itself after the connection broke; on PROD only the user does
//! ([`myxterm_files::Files::set_ftp_prod`]). S3 never does.

use super::{Conn, ConnEvent, FileConn, Source};
use gpui::Context;
use myxterm_file_login::{
    Kept, Note, Problem, Records, Retyped, SignIn, SignedIn, Step, Stop, Target, Typed,
};
use myxterm_files::ftp_signin::{AskFirst, FtpVault, LoginName};
use myxterm_files::{Caps, UnfinishedUpload, UploadState};

use myxterm_l10n::tr;
use myxterm_s3::BucketName;
use myxterm_sessions::s3::S3Problem;

pub(crate) use myxterm_file_login::Ask;

/// Why a saved session can't be opened, for "Can't open …: {why}".
pub(crate) fn problem_text(p: Problem) -> &'static str {
    match p {
        Problem::Kind => tr!("it isn't a files session"),
        Problem::NoHost => tr!("the session has no host"),
        Problem::HostNotAscii => {
            tr!("the host has letters outside a-z: type an international name in its xn-- form")
        }
        Problem::HostCharacters => tr!("the host has characters no host name has"),
        Problem::S3(p) => s3_problem_text(p),
    }
}

/// What is wrong with an S3 session; the editor says it next to the field.
pub(crate) fn s3_problem_text(p: S3Problem) -> &'static str {
    match p {
        S3Problem::Region => {
            tr!(
                "the region isn't valid: AWS regions look like eu-central-1, other servers often use us-east-1"
            )
        }
        S3Problem::Host => tr!("the server name isn't valid"),
        S3Problem::Port => tr!("the port isn't valid"),
        S3Problem::Addressing => {
            tr!("a server given by its IP address can't have the bucket in its name")
        }
        S3Problem::Bucket => {
            tr!("the bucket name isn't valid: 3 to 63 lower-case letters, digits, dots and dashes")
        }
        S3Problem::Folder => {
            tr!(
                "the start folder needs a bucket and can't start with / or contain . or .. as a name"
            )
        }
    }
}

/// The vault for one sign-in: a saved login leaves it only while the session still leads there and names it. The
/// session can be edited while the system's keychain answers (GHSA-46cm-f6wh-mw2h).
struct OneSession {
    vault: std::sync::Arc<dyn FtpVault>,
    still: myxterm_sshterm::broker::Still,
}

impl FtpVault for OneSession {
    fn asks_first(&self, id: &str) -> Result<Option<AskFirst>, myxterm_vault::Error> {
        self.vault.asks_first(id)
    }

    fn login_name(&self, id: &str) -> LoginName {
        self.vault.login_name(id)
    }

    fn release_to(
        &self,
        id: &str,
        to: &myxterm_vault::Destination<'_>,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        let released = self.vault.release_to(id, to);
        if !self.still.holds() {
            return Err(myxterm_vault::Error::SessionChanged);
        }
        released
    }

    fn mark_rejected(&self, id: &str) {
        // A login with a new password for the new server isn't refused by what the old one says.
        if self.still.holds() {
            self.vault.mark_rejected(id)
        }
    }

    fn accepted(&self, id: &str) {
        if self.still.holds() {
            self.vault.accepted(id)
        }
    }

    fn remember(
        &self,
        held: myxterm_vault::remember::Held,
    ) -> Result<(String, String), myxterm_vault::Error> {
        self.vault.remember(held)
    }
}

/// How long a typed secret waits for the answer to a question (the certificate, the bucket).
const TYPED_WAITS: std::time::Duration = std::time::Duration::from_secs(10 * 60);

fn records() -> Records {
    Records {
        pins: crate::rdp_view::pins_path(),
        // The file's name is older than S3.
        consent: myxterm_paths::config_dir().map(|d| d.join("ftp-plain-consent.toml")),
    }
}

/// "Remember" stored it, and the session doesn't use it.
fn kept_text(label: &str, s3: bool) -> String {
    if s3 {
        tr!(
            "The key was saved in Credentials as \u{201c}{label}\u{201d}, but not assigned: the session was changed or the connection given up.",
            label = label
        )
    } else {
        tr!(
            "The password was saved in Credentials as \u{201c}{label}\u{201d}, but not assigned: the session was changed or the connection given up.",
            label = label
        )
    }
}

impl FileConn {
    /// A connection of its own (no terminal). Nothing connects yet: [`FileConn::login_connect`] does.
    pub(crate) fn new_own(
        target: Target,
        environment: Option<String>,
        cx: &mut Context<Self>,
    ) -> FileConn {
        let label = target.label(None);
        let mut c = FileConn::blank(Some(Source::Own), label, environment, cx);
        c.conn = Conn::Asking(Box::new(Ask::Connect { note: None }));
        c.login = Some(SignIn::new(
            target,
            crate::ssh_tab::login_vault(),
            records(),
        ));
        c
    }

    /// The sign-in state; `None` for a connection over SSH.
    pub(crate) fn login(&self) -> Option<&SignIn> {
        self.login.as_ref()
    }

    /// Whether saved session `e` leads to where this connection is ([`SignIn::is_at`]). One that never came about shows
    /// nothing of any place: its next attempt goes where the session leads.
    pub(crate) fn login_is_at(&self, e: &myxterm_sessions::Entry) -> bool {
        let Some(l) = &self.login else { return true };
        let Ok(now) = Target::of(e) else { return false };
        let waits = match &self.conn {
            Conn::Asking(a) => matches!(**a, Ask::Connect { .. }),
            Conn::Unavailable(_) => true,
            _ => false,
        };
        waits && !l.ended_by_itself() || l.is_at(&now)
    }

    /// The environment of this connection's session `e` as it was edited. A PROD connection to where the session no longer
    /// leads keeps its own ([`crate::workspace::keeps_prod`]) until the next one, which is to the session's place.
    pub(crate) fn follow_environment(
        &mut self,
        e: &myxterm_sessions::Entry,
        cx: &mut Context<Self>,
    ) {
        if crate::workspace::keeps_prod(self.is_prod(), || self.login_is_at(e)) {
            // An edit that left no place to connect to: the next connection isn't to the session's either.
            self.next_environment = Target::of(e).is_ok().then(|| e.environment.clone());
        } else {
            self.next_environment = None;
            self.set_environment(e.environment.clone(), cx);
        }
    }

    /// The connection is where the session leads again.
    pub(crate) fn take_environment(&mut self, cx: &mut Context<Self>) {
        if let Some(env) = self.next_environment.take() {
            self.set_environment(env, cx);
        }
    }

    /// [`SignIn::not_assigned`].
    pub(crate) fn login_not_assigned(&mut self, new: &str, real: Option<String>) {
        if let Some(l) = &mut self.login {
            l.not_assigned(new, real);
        }
    }

    /// What the back end can guarantee, where it says so (not over SSH).
    pub(crate) fn login_caps(&self) -> Option<Caps> {
        Some(self.login.as_ref()?.signed()?.caps)
    }

    #[cfg(test)]
    pub(crate) fn set_login_vault(
        &mut self,
        vault: std::sync::Arc<dyn myxterm_files::ftp_signin::FtpVault>,
    ) {
        if let Some(l) = self.login.as_mut() {
            l.set_vault(vault);
        }
    }

    /// The question on screen, if there is one.
    pub(crate) fn login_ask(&self) -> Option<&Ask> {
        match &self.conn {
            Conn::Asking(a) => Some(a.as_ref()),
            _ => None,
        }
    }

    /// Runs `f` on the sign-in state, and what it says to do next.
    fn login_do(
        &mut self,
        f: impl FnOnce(&mut SignIn, bool) -> Option<Step>,
        cx: &mut Context<Self>,
    ) {
        let prod = self.is_prod();
        let Some(l) = self.login.as_mut() else { return };
        let Some(step) = f(l, prod) else { return };
        // A saved login's name is in its record: read before it is asked about or shown as somebody else's.
        if let Some(id) = l.unread_for(&step) {
            let ids = [id.to_string()];
            self.label = l.label();
            self.conn = Conn::Starting;
            let run = self.run;
            let read = crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&ids));
            cx.spawn(async move |this, cx| {
                // If it can't be read, the engine says why.
                let _ = read.await;
                let _ = this.update(cx, |c, cx| {
                    if c.run == run && c.conn == Conn::Starting {
                        c.login_step(step, cx);
                    }
                });
            })
            .detach();
            cx.emit(ConnEvent::State);
            return cx.notify();
        }
        self.login_step(step, cx);
    }

    fn login_step(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(l) = self.login.as_ref() else { return };
        self.label = l.label();
        match step {
            Step::Ask(a) => {
                if l.holds_login() {
                    self.wipe_later(a.clone(), cx);
                }
                self.conn = Conn::Asking(Box::new(a));
            }
            Step::Failed(reason) => self.conn = Conn::Unavailable(reason),
            Step::Start(login) => {
                let label = self.label.clone();
                let still = crate::place::still_target(l.target());
                let login = login.guard(|vault| std::sync::Arc::new(OneSession { vault, still }));
                return self.run(|notify| login.start(label, notify), cx);
            }
        }
        cx.emit(ConnEvent::State);
        cx.notify();
    }

    /// A question that nobody answers doesn't hold what was typed for ever.
    fn wipe_later(&self, asked: Ask, cx: &mut Context<Self>) {
        let run = self.run;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPED_WAITS).await;
            let _ = this.update(cx, |c, cx| {
                if c.run == run && c.login_ask() == Some(&asked) {
                    c.login_cancel(Some(Note::Expired), cx);
                }
            });
        })
        .detach();
    }

    /// The user asked to connect (opened the session, pressed Connect or Reconnect).
    pub(crate) fn login_connect(&mut self, cx: &mut Context<Self>) {
        self.reset(tr!("the connection ended"));
        // Before the first question of the new place. The attempt's own events tell the views.
        if let Some(env) = self.next_environment.take() {
            self.environment = env;
        }
        self.login_do(|l, prod| Some(l.begin(prod)), cx);
    }

    /// Stops an attempt, or puts a question away: nothing runs and nothing typed is kept.
    pub(crate) fn login_cancel(&mut self, note: Option<Note>, cx: &mut Context<Self>) {
        self.reset(tr!("the connection ended"));
        self.login_do(|l, _| Some(l.cancel(note)), cx);
    }

    /// The attempt ended without an answer to a question (the connection was lost, maybe right after the sign-in).
    pub(super) fn login_over(&mut self) {
        if let Some(l) = self.login.as_mut() {
            l.attempt_over();
        }
    }

    /// "Connect without encryption" (on PROD the card asked for the second press).
    pub(crate) fn login_agree_plain(&mut self, cx: &mut Context<Self>) {
        self.login_do(SignIn::agree_plain, cx);
    }

    /// "Use it" on the confirm card (on PROD the card asked for the second press).
    pub(crate) fn login_confirm(&mut self, cx: &mut Context<Self>) {
        self.login_do(SignIn::confirm, cx);
    }

    /// The sign-in card's button.
    pub(crate) fn login_typed(&mut self, typed: Typed, cx: &mut Context<Self>) {
        self.login_do(|l, prod| l.typed(typed, prod), cx);
    }

    /// The bucket card's button.
    pub(crate) fn login_bucket(
        &mut self,
        bucket: BucketName,
        key: Option<Retyped>,
        cx: &mut Context<Self>,
    ) {
        self.login_do(|l, prod| l.bucket(bucket, key, prod), cx);
    }

    /// The engine found a bucket in another region than the one in use so far.
    pub(super) fn region_told(&mut self, bucket: String, region: String) {
        if let Some(l) = self.login.as_mut() {
            l.region_told(bucket, region);
        }
    }

    /// The address this connection is to, as [`myxterm_file_login::Leftover::server`] has it.
    pub(crate) fn server(&self) -> String {
        (self.login.as_ref()).map_or_else(String::new, |l| l.target().address())
    }

    /// The new connection works: it removes what earlier ones to the same server left behind. After the first listing,
    /// so that browsing doesn't wait for it.
    pub(super) fn adopt_leftovers(&mut self) {
        let server = self.server();
        let Some(l) = self.login.as_mut().filter(|l| l.signed().is_some()) else {
            return;
        };
        if !std::mem::take(&mut self.adopts) {
            return;
        }
        let left = (l.leftovers_mut()).adopt(&server);
        if let Some(files) = self.files() {
            left.into_iter().for_each(|up| files.remove_unfinished(up));
        }
    }

    /// What became of an upload that never got to be a file. `now`: the engine of the connection that is open says so.
    pub(super) fn unfinished_told(
        &mut self,
        upload: UnfinishedUpload,
        state: UploadState,
        server: &str,
        now: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(l) = self.login.as_mut() else { return };
        let path = upload.path.clone();
        if l.leftovers_mut().told(upload, state, server, now) {
            cx.emit(ConnEvent::Notice(tr!(
                "The parts of the unfinished upload of {name} were removed from the server.",
                name = crate::file_list::display_name(&path)
            )));
        }
    }

    /// "Remove" on the row of an unfinished upload. Answered by [`FileConn::unfinished_told`].
    pub(crate) fn remove_unfinished(&mut self, upload_id: &str, cx: &mut Context<Self>) {
        if self.files().is_none() {
            return;
        }
        let server = self.server();
        let up = (self.login.as_mut()).and_then(|l| l.leftovers_mut().remove(upload_id, &server));
        if let (Some(files), Some(up)) = (self.files(), up) {
            files.remove_unfinished(up);
            cx.notify();
        }
    }

    /// "Trust for this host and port": the certificate the user read on the card.
    pub(crate) fn login_trust(&mut self, sha256: [u8; 32], cx: &mut Context<Self>) {
        self.login_do(|l, prod| l.trust(sha256, prod), cx);
    }

    /// The saved session was edited. The environment is applied at once elsewhere ([`FileConn::set_environment`]).
    pub(crate) fn set_login_target(&mut self, target: Target, cx: &mut Context<Self>) {
        self.login_do(|l, _| l.retarget(target), cx);
    }

    /// The environment changed while the connection is open (see [`FileConn::set_environment`]).
    pub(super) fn login_environment_changed(&mut self, cx: &mut Context<Self>) {
        let Some(l) = &self.login else { return };
        let prod = self.is_prod();
        if let Some(c) = &self.client
            && !l.target().is_s3()
        {
            c.set_ftp_prod(prod);
        }
        // A sign-in under way was started by the rules of the old environment.
        if prod && matches!(self.conn, Conn::Starting) {
            self.login_cancel(Some(Note::NowProd), cx);
        }
    }

    pub(super) fn login_signed_in(&mut self, s: SignedIn, cx: &mut Context<Self>) {
        let Some(l) = self.login.as_mut() else { return };
        let s3 = l.target().is_s3();
        if let Some(Err(why)) = &s.remembered {
            let why = why.trim_end_matches('.');
            cx.emit(ConnEvent::Notice(if s3 {
                tr!(
                    "Couldn't save the secret key: {reason}; you're connected anyway",
                    reason = why
                )
            } else {
                tr!(
                    "Couldn't save the password: {reason}; you're connected anyway",
                    reason = why
                )
            }));
        }
        if s.unencrypted_credential {
            // The credential allows it ("may be sent unencrypted"); it is said each time all the same.
            let text = if s3 {
                tr!(
                    safety,
                    "The saved key is used over http: files and names can be read on the way."
                )
            } else {
                tr!(
                    safety,
                    "The saved password was sent unencrypted (plain FTP)."
                )
            };
            cx.emit(ConnEvent::Notice(text.into()));
        }
        match l.signed_in(s) {
            Some(Kept::Assign {
                session,
                credential,
                label,
            }) => cx.emit(ConnEvent::AssignCredential {
                session,
                credential,
                label,
            }),
            Some(Kept::Unassigned { label }) => cx.emit(ConnEvent::Notice(kept_text(&label, s3))),
            None => {}
        }
        self.adopts = true;
        self.label = l.label();
    }

    /// The sign-in worked in the moment it was given up.
    pub(super) fn signed_in_late(&mut self, s: SignedIn, cx: &mut Context<Self>) {
        if let Some(Ok((_, label))) = &s.remembered {
            let s3 = s.region.is_some();
            cx.emit(ConnEvent::Notice(kept_text(label, s3)));
        }
    }

    /// The sign-in failed, or the connection is over for good.
    pub(super) fn login_stopped(&mut self, stop: Stop, cx: &mut Context<Self>) {
        self.reset(&stop.reason());
        self.login_do(|l, _| Some(l.stopped(stop)), cx);
    }
}
