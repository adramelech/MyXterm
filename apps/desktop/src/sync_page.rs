//! Settings > Sync (SYNC-001): connecting with a preview, the state in one sentence, the waiting list, the computers, and
//! the ways back. Everything is asked in the page: no dialog, and nothing takes the keyboard. What runs is in `sync_run.rs`.

use super::backup_page::{show_label, when};
use super::sync_run::{Core, Job, unavailable};
use super::*;
use crate::sync_disk::Disk;
use myxterm_sync::engine::{Computer, JoinFailed, Joining, Last, Preview, Report, Step, Trouble};
use myxterm_sync::folder::{BadFolder, Folder, Storage as _, choose};
use myxterm_sync::item::{Add, What};
use myxterm_sync::plan::{Change, Choice, Go, Offer, Reason, Row, bulk};
use myxterm_sync::seal::JoinError;
use myxterm_sync::state::Status;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::Zeroizing;

/// Rows shown before "Show all", and at most.
const SHOWN: usize = 20;
const MOST: usize = 200;
/// Fields shown of one version that change nothing that matters, and reasons. The others are shown always.
const FIELDS: usize = 12;
const PASSPHRASE_CHARS: usize = 64;

/// The way to a connection. Nothing is written, here or in the folder, before "Connect".
#[derive(Default)]
enum Setup {
    #[default]
    No,
    /// Something runs; the switch stops it.
    Wait(Arc<AtomicBool>),
    /// Other computers use the folder: their passphrase is asked for.
    Type {
        dir: PathBuf,
        error: Option<String>,
    },
    Ready(Box<Ready>),
}

struct Ready {
    dir: PathBuf,
    joining: Joining,
    preview: Preview,
    link: bool,
    /// The folder is empty: this computer is the first.
    new: bool,
}

/// A question in the page.
#[derive(Clone, PartialEq)]
enum Ask {
    TakeBack,
    Revert,
    Remove { dev: String, name: String },
    NewKey,
    Stop,
}

#[derive(Default)]
pub(super) struct Page {
    notice: Option<(String, bool)>,
    /// The passphrase while it is shown.
    pub key: Option<Zeroizing<String>>,
    setup: Setup,
    /// Answers of an earlier attempt are dropped.
    seq: u64,
    all: bool,
    ask: Option<Ask>,
    input: Option<Entity<TextInput>>,
}

impl Page {
    pub fn say(&mut self, text: String, bad: bool) {
        self.notice = Some((text, bad));
    }

    /// What a pass has to tell beyond the lists.
    pub fn keep(&mut self, r: &Report, by_hand: bool) {
        let t = r.took;
        let n = t.new + t.changed + t.gone;
        let mut out = Vec::new();
        let mut bad = false;
        if n > 0 {
            out.push(trn!(
                n = n,
                one = "{n} change from your other computers was taken over.",
                other = "{n} changes from your other computers were taken over."
            ));
        } else if by_hand && r.ask.is_none() && r.rows.is_empty() {
            out.push(tr!("Everything is in sync.").into());
        }
        if !r.left.is_empty() {
            bad = true;
            out.push(tr!(
                "Left as they are, because they were edited since: {names}.",
                names = list(&r.left)
            ));
        }
        let mut old = r.notes.old.clone();
        old.extend(r.notes.behind.iter().cloned());
        old.dedup();
        if !old.is_empty() {
            bad = true;
            out.push(tr!(
                safety,
                "The file of {names} is older than one seen before, so it is ignored. Somebody may have put an old copy back.",
                names = list(&old)
            ));
        }
        if r.notes.refused > 0 {
            bad = true;
            out.push(trn!(
                n = r.notes.refused,
                one = "{n} item in the folder breaks a rule or needs a newer MyXterm, and was not used.",
                other = "{n} items in the folder break a rule or need a newer MyXterm, and were not used."
            ));
        }
        if !out.is_empty() {
            self.say(out.join(" "), bad);
        } else if by_hand {
            self.notice = None;
        }
    }
}

fn list(names: &[String]) -> String {
    let mut out = names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > 5 {
        out.push_str(", \u{2026}");
    }
    out
}

pub(super) fn wrong_key() -> &'static str {
    tr!("No file in the folder opens with this passphrase.")
}

fn trouble_text(t: &Trouble) -> String {
    match t {
        Trouble::NoFolder => tr!(
            "The sync folder isn't here now: a drive that isn't connected, or a cloud app that isn't running. Your sessions are untouched, and sync goes on when it is back."
        )
        .into(),
        Trouble::Emptied => tr!(
            safety,
            "The sync folder is empty, and it had files before. Nothing was deleted here."
        )
        .into(),
        Trouble::Folder(e) => tr!("The sync folder can't be used: {e}.", e = e),
        Trouble::Here(e) => tr!("Nothing was synced: {e}.", e = e),
        Trouble::Backup(e) => {
            tr!("No backup could be made, so nothing was taken over: {e}.", e = e)
        }
        Trouble::Key(e) => tr!(
            "The keychain of this computer didn't give the key of the sync folder: {e}.",
            e = e
        ),
    }
}

pub(super) fn bad_folder(e: BadFolder) -> &'static str {
    match e {
        BadFolder::Root => tr!("Choose a folder on the drive, not the whole drive."),
        BadFolder::Own => {
            tr!("This folder belongs to MyXterm or holds your keys. Choose another one.")
        }
        BadFolder::Missing => tr!("This folder can't be opened."),
    }
}

/// The name of a synced field.
pub(super) fn field_name(f: &str) -> &'static str {
    match f {
        "name" => tr!(ctx = "session field", "Name"),
        "folder" => tr!(ctx = "session field", "Folder"),
        "host" => tr!(ctx = "session field", "Host"),
        "user" => tr!(ctx = "session field", "User"),
        "port" => tr!(ctx = "session field", "Port"),
        "jump" => tr!(ctx = "session field", "Jump hosts"),
        "kind" => tr!(ctx = "session field", "Type"),
        "environment" => tr!(ctx = "session field", "Environment"),
        "notes" => tr!(ctx = "session field", "Notes"),
        "ssh.compression" => tr!(ctx = "session field", "Compression"),
        "ssh.x11" => tr!(ctx = "session field", "X11 forwarding"),
        "ssh.x11_trusted" => tr!(ctx = "session field", "Trusted X11"),
        "ssh.agent_forwarding" => tr!(ctx = "session field", "Agent forwarding"),
        "ssh.agent_forwarding_use" => {
            tr!(ctx = "session field", "Agent forwarding: ask or not")
        }
        "ssh.keepalive_secs" => tr!(ctx = "session field", "Keepalive (s)"),
        "ssh.connect_timeout_secs" => tr!("Connect timeout (s)"),
        "ssh.proxy.kind" => tr!(ctx = "session field", "Proxy type"),
        "ssh.proxy.host" => tr!(ctx = "session field", "Proxy host"),
        "ssh.proxy.port" => tr!(ctx = "session field", "Proxy port"),
        "ssh.proxy.username" => tr!(ctx = "session field", "Proxy user"),
        "ssh.legacy.sha1_kex"
        | "ssh.legacy.group1_kex"
        | "ssh.legacy.ssh_rsa_host_key"
        | "ssh.legacy.cbc_ciphers"
        | "ssh.legacy.hmac_sha1"
        | "ssh.legacy.rsa_sha1_signatures" => tr!(ctx = "session field", "Old, weak algorithms"),
        "ssh.no_auto_reconnect" => tr!("Never reconnect automatically"),
        "ssh.ask_sign_in" => tr!("Ask for credentials on connect"),
        "ssh.no_monitor" => tr!(ctx = "session field", "Doesn't show the host's load"),
        "ssh.files_only" => tr!(ctx = "session field", "Open as"),
        "desktop.tunnel_via" => tr!(ctx = "session field", "SSH tunnel through"),
        "desktop.fullscreen" => tr!(ctx = "session field", "Full screen"),
        "desktop.cert_tofu" => tr!(ctx = "session field", "Trust a new certificate"),
        "desktop.embed" => tr!(ctx = "session field", "Open in"),
        "desktop.nla" => tr!(ctx = "session field", "Network Level Authentication"),
        "desktop.legacy_graphics" => tr!(ctx = "session field", "Old graphics mode"),
        "desktop.require_tls" => tr!(ctx = "session field", "Require TLS"),
        "desktop.clipboard" => tr!(ctx = "session field", "Shared clipboard"),
        "desktop.clipboard_on_click" => tr!("Clipboard text sent when you click in"),
        "desktop.fast_picture" => tr!(ctx = "session field", "Picture"),
        "desktop.keep_alive_mins" => tr!(ctx = "session field", "Keep alive"),
        "desktop.blank_password" => tr!(ctx = "session field", "Blank password"),
        "desktop.sharp_picture" => tr!("Sharp picture on scaled displays"),
        "desktop.keyboard" => tr!(ctx = "session field", "Keyboard layout"),
        "desktop.play_sound" => tr!("Play sound from the remote computer"),
        "desktop.gateway.host" => tr!(ctx = "session field", "Remote Desktop Gateway"),
        "desktop.gateway.port" => tr!(ctx = "session field", "Gateway port"),
        "desktop.gateway.user" => tr!(ctx = "session field", "Gateway user"),
        "desktop.gateway.same_user" => {
            tr!(ctx = "session field", "Same password for the gateway")
        }
        "web.url" => tr!(ctx = "session field", "Address"),
        "ftp.mode" => tr!(ctx = "session field", "FTP encryption"),
        "ftp.anonymous" => tr!("Anonymous (no account)"),
        "ftp.folder" | "s3.folder" => tr!(ctx = "session field", "Folder on the server"),
        "s3.service" => tr!(ctx = "session field", "Service"),
        "s3.region" => tr!(ctx = "session field", "Region"),
        "s3.security" => tr!(ctx = "session field", "S3 encryption"),
        "s3.addressing" => tr!(ctx = "session field", "Address style"),
        "s3.bucket" => tr!(ctx = "session field", "Bucket"),
        "favorite" => tr!(ctx = "session field", "Favorite"),
        "terminal.bell" => tr!(ctx = "setting name", "Bell"),
        "terminal.paste_line_ms"
        | "terminal.paste_block"
        | "terminal.paste_block_ms"
        | "terminal.paste_wait" => tr!("Slow paste, for consoles that lose pasted text"),
        "term" => tr!(ctx = "session field", "Terminal type"),
        "files_auto" => tr!("Open Files automatically"),
        "look.tint" | "tint" => tr!(ctx = "session field", "Background tint"),
        "look.icon" | "icon" => tr!(ctx = "session field", "Icon"),
        "look.background" => tr!(ctx = "session field", "Background colour"),
        "look.cursor" => tr!(ctx = "session field", "Cursor colour"),
        "colour" => tr!(ctx = "session field", "Colour"),
        "production_like" => tr!("Counts as PROD"),
        "text" => tr!(ctx = "session field", "Text"),
        "heading" => tr!(ctx = "session field", "Heading"),
        _ => "",
    }
}

fn value(v: &str) -> String {
    match v {
        "" => tr!(ctx = "session field value", "none").into(),
        "true" => tr!(ctx = "setting value", "On").into(),
        "false" => tr!(ctx = "setting value", "Off").into(),
        v => format!("\u{201c}{v}\u{201d}"),
    }
}

fn reason_text(r: &Reason) -> String {
    match r {
        Reason::Route => tr!(safety, "It would connect to another place.").into(),
        Reason::Weaker(f) => {
            let mut names: Vec<&str> = f.iter().map(|f| field_name(f)).collect();
            names.dedup();
            tr!(
                safety,
                "It would be protected less: {what}.",
                what = names.join(", ")
            )
        }
        Reason::Looser(n) => trn!(
            safety,
            n = *n,
            one = "{n} session here would be guarded less.",
            other = "{n} sessions here would be guarded less."
        ),
        Reason::SameName { other, gone: false } => tr!(
            safety,
            "Its name is easily taken for \u{201c}{other}\u{201d}, which is here.",
            other = other
        ),
        Reason::SameName { other, gone: true } => tr!(
            safety,
            "Its name is easily taken for \u{201c}{other}\u{201d}, which was here before.",
            other = other
        ),
        Reason::ProxyCommand => {
            tr!("On the other computer it goes through a proxy command. Commands are not synced.")
                .into()
        }
        Reason::NoTunnel => tr!("The session it is tunnelled through isn't here.").into(),
        Reason::Awaited => tr!(
            safety,
            "A tunnel or a remote desktop here goes through a session with this id. It would go through this one."
        )
        .into(),
        Reason::IsTunnel => tr!("Another session here is tunnelled through it.").into(),
        Reason::ProdThere => tr!(
            safety,
            "It is PROD on the other computer and would not be PROD here."
        )
        .into(),
        Reason::LabelUsed => tr!("Sessions here use this label.").into(),
        Reason::LabelColour => {
            tr!(safety, "It is the colour of a label that counts as PROD.").into()
        }
        Reason::Text => tr!("The text of the snippet is another one.").into(),
        Reason::GoneInUse => {
            tr!("It is PROD here, or has something that only this computer knows.").into()
        }
        Reason::Lab => tr!(
            safety,
            "It is a lab here, where AI agents may do more without asking."
        )
        .into(),
        Reason::Many => tr!("It came together with many other changes.").into(),
    }
}

pub(super) fn add_text(a: &Add) -> String {
    match a {
        Add::Credential => tr!(ctx = "sync: this computer adds", "a saved password or key").into(),
        Add::ProxyCredential => {
            tr!(ctx = "sync: this computer adds", "a saved proxy password").into()
        }
        Add::RootPassword => tr!(ctx = "sync: this computer adds", "a saved root password").into(),
        Add::GatewayCredential => {
            tr!(ctx = "sync: this computer adds", "a saved gateway password").into()
        }
        Add::KeyFile => tr!(ctx = "sync: this computer adds", "a key file").into(),
        Add::AgentForwarding => tr!(ctx = "sync: this computer adds", "agent forwarding").into(),
        Add::TrustedX11 => tr!(ctx = "sync: this computer adds", "trusted X11").into(),
        Add::OwnXServer => tr!(ctx = "sync: this computer adds", "MyXterm's own X server").into(),
        Add::Forwards(n) => trn!(
            ctx = "sync: this computer adds",
            n = *n,
            one = "{n} port forward",
            other = "{n} port forwards"
        ),
        Add::StartCommand => tr!(ctx = "sync: this computer adds", "a start command").into(),
        Add::ProxyCommand => tr!(ctx = "sync: this computer adds", "a proxy command").into(),
        Add::SharedFolders(n) => trn!(
            ctx = "sync: this computer adds",
            n = *n,
            one = "{n} shared folder",
            other = "{n} shared folders"
        ),
        Add::Variables(n) => trn!(
            ctx = "sync: this computer adds",
            n = *n,
            one = "{n} environment variable",
            other = "{n} environment variables"
        ),
        Add::Tunnels(n) => trn!(
            ctx = "sync: this computer adds",
            n = *n,
            one = "{n} tunnel through it",
            other = "{n} tunnels through it"
        ),
    }
}

fn adds_text(adds: &[Add]) -> String {
    let parts: Vec<String> = adds.iter().map(add_text).collect();
    tr!(
        safety,
        "This computer adds: {what}.",
        what = parts.join(", ")
    )
}

/// Where a version comes from. A claim: whoever has the passphrase can write any name.
fn source_text(o: &Offer) -> String {
    let files = list(&o.files);
    let what = if o.gone {
        tr!("Deleted, says the file of {computer}.", computer = files)
    } else {
        tr!("From the file of {computer}.", computer = files)
    };
    if o.by.is_empty() || o.files == [o.by.clone()] {
        what
    } else {
        format!("{what} {}", tr!("Last edited by {name}.", name = o.by))
    }
}

fn status_text(c: &Computer) -> String {
    match &c.status {
        Status::Read(_) => tr!("Last file: {date}", date = when(c.time)),
        Status::Old(_) => tr!("Its file is older than one seen before, so it is ignored.").into(),
        Status::Damaged => tr!("The file is damaged or not complete yet.").into(),
        Status::OldPassphrase => {
            tr!("Still on the old passphrase. Type the new one on that computer.").into()
        }
        Status::OtherKey => tr!(
            "Under another passphrase: it was changed on another computer, or the file isn't yours."
        )
        .into(),
        Status::Newer => tr!("Written by a newer MyXterm. Update this one.").into(),
        Status::Refused => tr!("Not used: it is too large or breaks a rule.").into(),
    }
}

fn here_name() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

/// What connecting would do, line by line.
fn preview_lines(p: &Preview) -> Vec<String> {
    let mut out = Vec::new();
    if !p.computers.is_empty() {
        let names: Vec<String> = (p.computers.iter())
            .map(|c| c.name.clone())
            .filter(|n| !n.is_empty())
            .collect();
        out.push(tr!(
            "Computers in the folder: {names}.",
            names = list(&names)
        ));
        out.push(trn!(
            n = p.takes.new,
            one = "{n} item comes to this computer.",
            other = "{n} items come to this computer."
        ));
        out.push(trn!(
            n = p.same,
            one = "{n} item is the same on both sides.",
            other = "{n} items are the same on both sides."
        ));
    }
    out.push(trn!(
        n = p.sends,
        one = "{n} item goes from this computer into the folder.",
        other = "{n} items go from this computer into the folder."
    ));
    if !p.rows.is_empty() {
        out.push(trn!(
            n = p.rows.len(),
            one = "{n} item differs or needs a look. It stays as it is here and waits for your decision.",
            other = "{n} items differ or need a look. They stay as they are here and wait for your decision."
        ));
    }
    if p.local_kinds > 0 {
        out.push(trn!(
            n = p.local_kinds,
            one = "{n} local shell or serial session stays on this computer only.",
            other = "{n} local shells and serial sessions stay on this computer only."
        ));
    }
    if p.unfit > 0 {
        out.push(unfit_text(p.unfit));
    }
    if p.missing > 0 {
        out.push(missing_text(p.missing));
    }
    out
}

fn unfit_text(n: usize) -> String {
    trn!(
        n = n,
        one = "{n} item can't be synced, because its name or address has characters that mislead.",
        other = "{n} items can't be synced, because their names or addresses have characters that mislead."
    )
}

fn full_text(n: usize) -> String {
    trn!(
        n = n,
        one = "{n} item was edited on more computers than sync can count, so it is not synced any more. A connection with a new folder starts again.",
        other = "{n} items were edited on more computers than sync can count, so they are not synced any more. A connection with a new folder starts again."
    )
}

/// The step "Take back" is about.
fn back_text(b: &Last) -> String {
    match &b.kept {
        Some(name) => tr!(
            "On {date} you kept \u{201c}{name}\u{201d} as it is here.",
            date = when(b.at),
            name = name
        ),
        None => trn!(
            n = b.items,
            one = "On {date}, {n} item here was changed by sync.",
            other = "On {date}, {n} items here were changed by sync.",
            date = when(b.at)
        ),
    }
}

/// What taking it back does: not the same after "Keep mine" as after something that came in (code review S10).
fn back_means(b: &Last) -> String {
    if b.kept.is_some() {
        return tr!(
            safety,
            "Then the version of the other computer, which you turned down, comes here."
        )
        .into();
    }
    let mut out: String = tr!("They become again what they were before, here and on your other computers. What was edited since stays.").into();
    if b.new > 0 {
        out.push(' ');
        out += &trn!(
            safety,
            n = b.new,
            one = "{n} of them was new: it is deleted, here and on your other computers.",
            other = "{n} of them were new: they are deleted, here and on your other computers."
        );
    }
    out
}

fn missing_text(n: usize) -> String {
    trn!(
        n = n,
        one = "{n} file isn't on this computer yet; the cloud app still has to bring it.",
        other = "{n} files aren't on this computer yet; the cloud app still has to bring them."
    )
}

/// The other half of a connection attempt.
enum Tried {
    Type(PathBuf, Option<String>),
    Ready(Box<Ready>),
    Failed(String),
    Cancelled,
}

fn ready(joining: Joining, dir: PathBuf, link: bool, new: bool) -> Tried {
    let preview = Disk::here()
        .map_err(Trouble::Here)
        .and_then(|d| joining.preview(&d, link));
    match preview {
        Ok(preview) => Tried::Ready(Box::new(Ready {
            dir,
            joining,
            preview,
            link,
            new,
        })),
        Err(t) => Tried::Failed(trouble_text(&t)),
    }
}

/// Looks into the picked folder. An empty one gets a new passphrase.
fn look_into(picked: &std::path::Path) -> Tried {
    let disk = match Disk::here() {
        Ok(d) => d,
        Err(e) => return Tried::Failed(e),
    };
    let dir = match choose(picked, &disk.private()) {
        Ok(d) => d,
        Err(e) => return Tried::Failed(bad_folder(e).into()),
    };
    match Folder::new(&dir).list() {
        Ok(files) if !files.is_empty() => return Tried::Type(dir, None),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Tried::Failed(trouble_text(&Trouble::Folder(e.to_string())));
        }
        _ => {}
    }
    let cost = myxterm_sync::seal::cost();
    let folder = dir.to_string_lossy().into_owned();
    match Joining::new(&here_name(), crate::about::version(), &folder, cost) {
        Ok(j) => ready(j, dir, false, true),
        Err(t) => Tried::Failed(trouble_text(&t)),
    }
}

fn try_passphrase(dir: PathBuf, typed: &str, stop: &AtomicBool) -> Tried {
    let folder = dir.to_string_lossy().into_owned();
    let joined = Joining::join(
        &here_name(),
        crate::about::version(),
        &folder,
        &Folder::new(&dir),
        typed,
        &mut |_, _| !stop.load(Ordering::Relaxed),
    );
    match joined {
        Ok(j) => ready(j, dir, false, false),
        Err(JoinFailed::Join(JoinError::Cancelled)) => Tried::Cancelled,
        Err(JoinFailed::Join(JoinError::WrongPassphrase)) => {
            Tried::Type(dir, Some(wrong_key().into()))
        }
        Err(JoinFailed::Join(JoinError::NoFile)) => Tried::Type(
            dir,
            Some(
                tr!("No file could be read yet. Let the cloud app finish, then try again.").into(),
            ),
        ),
        Err(JoinFailed::Trouble(t)) => Tried::Failed(trouble_text(&t)),
    }
}

impl Workspace {
    /// Settings were opened.
    pub(super) fn sync_page_init(&mut self, cx: &mut Context<Self>) {
        self.sync_seen();
        if self.syncs.page.input.is_none() {
            let input = cx.new(|cx| {
                TextInput::new(tr!("Passphrase of the sync folder"), "", cx)
                    .mono()
                    .first_line_paste()
                    .max_len(PASSPHRASE_CHARS)
            });
            self.syncs.page.input = Some(input);
        }
    }

    // --- Connecting ---

    /// `again`: the folder of a connection that exists has moved.
    fn sync_choose(&mut self, again: bool, cx: &mut Context<Self>) {
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(tr!(ctx = "file dialog", "Use this folder").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |ws, cx| {
                    if again {
                        ws.sync_do(Job::Folder(path), cx);
                    } else {
                        ws.sync_picked(path, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn sync_picked(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.sync_try(cx, move |_| look_into(&path));
    }

    /// Runs one step of connecting off the interface's thread.
    fn sync_try(
        &mut self,
        cx: &mut Context<Self>,
        step: impl FnOnce(&AtomicBool) -> Tried + Send + 'static,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        let p = &mut self.syncs.page;
        p.seq += 1;
        p.notice = None;
        p.setup = Setup::Wait(stop.clone());
        let seq = p.seq;
        let run = cx.background_spawn(async move { step(&stop) });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            let _ = this.update(cx, |ws, cx| {
                let p = &mut ws.syncs.page;
                if p.seq != seq {
                    return;
                }
                p.setup = match done {
                    Tried::Type(dir, error) => Setup::Type { dir, error },
                    Tried::Ready(r) => Setup::Ready(r),
                    Tried::Cancelled => Setup::No,
                    Tried::Failed(e) => {
                        p.say(e, true);
                        Setup::No
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sync_type(&mut self, cx: &mut Context<Self>) {
        let typed = self.sync_typed(cx);
        let p = &mut self.syncs.page;
        if let Setup::Type { dir, .. } = &p.setup {
            let dir = dir.clone();
            self.sync_try(cx, move |stop| try_passphrase(dir, &typed, stop));
        }
    }

    fn sync_typed(&mut self, cx: &mut Context<Self>) -> Zeroizing<String> {
        let input = self.syncs.page.input.clone();
        Zeroizing::new(input.map_or_else(String::new, |i| i.update(cx, |i, cx| i.take_text(cx))))
    }

    /// Sessions with the same address are the same session, or not: the preview is worked out anew.
    fn sync_link(&mut self, cx: &mut Context<Self>) {
        if let Setup::Ready(r) = std::mem::take(&mut self.syncs.page.setup) {
            self.sync_try(cx, move |_| {
                let link = !r.link;
                ready(r.joining, r.dir, link, r.new)
            });
        }
    }

    fn sync_cancel(&mut self, cx: &mut Context<Self>) {
        let p = &mut self.syncs.page;
        if let Setup::Wait(stop) = &p.setup {
            stop.store(true, Ordering::Relaxed);
        }
        p.seq += 1;
        p.setup = Setup::No;
        cx.notify();
    }

    /// "Connect": a backup, the stores, then the first file.
    fn sync_connect(&mut self, cx: &mut Context<Self>) {
        if self.editor.is_some() || self.syncs.busy || self.syncs.on || unavailable().is_some() {
            return;
        }
        let Setup::Ready(r) = std::mem::take(&mut self.syncs.page.setup) else {
            return;
        };
        self.syncs.page.seq += 1;
        self.syncs.page.setup = Setup::Wait(Arc::default());
        self.syncs.busy = true;
        let folder = Folder::new(&r.dir);
        let begun = cx.background_spawn({
            let folder = folder.clone();
            async move {
                let disk = Disk::here()?;
                let lock = disk.lock()?.filter(|_| !disk.connected());
                let lock = lock.ok_or_else(|| {
                    tr!("Another MyXterm has connected this profile meanwhile.").to_owned()
                })?;
                if r.new {
                    folder.make().map_err(|e| e.to_string())?;
                    if !folder.list().map_err(|e| e.to_string())?.is_empty() {
                        return Err(tr!(
                            "Another computer has connected to this folder meanwhile. Choose it again."
                        )
                        .to_owned());
                    }
                }
                let begun = r.joining.begin(&disk, r.link);
                let (sync, p) = begun.map_err(|t| trouble_text(&t))?;
                Ok::<_, String>((disk, lock, sync, p))
            }
        });
        cx.spawn(async move |this, cx| {
            let (disk, lock, mut sync, p) = match begun.await {
                Ok(b) => b,
                Err(e) => {
                    let _ = this.update(cx, |ws, cx| {
                        ws.syncs.busy = false;
                        ws.syncs.page.setup = Setup::No;
                        ws.syncs.page.say(e, true);
                        cx.notify();
                    });
                    return;
                }
            };
            let applied = this.update(cx, |ws, cx| ws.sync_write(&p.changes, cx));
            let Ok(applied) = applied else { return };
            let (sync, done) = (cx.background_spawn(async move {
                let done = sync.finish(&disk, &folder, p, applied);
                drop(lock);
                (sync, done)
            }))
            .await;
            let _ = this.update(cx, |ws, cx| {
                ws.syncs.busy = false;
                ws.syncs.on = true;
                ws.syncs.page.setup = Setup::No;
                ws.syncs.core = Some(Box::new(Core::new(sync)));
                match done {
                    Ok(r) => {
                        ws.syncs.page.say(tr!("Connected.").into(), false);
                        ws.sync_show(r, false, cx);
                    }
                    Err(t) => ws.syncs.trouble = Some(t),
                }
                // Reads what the first file has changed, and settles the marks.
                ws.sync_do(Job::pass(), cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // --- Steps ---

    fn sync_decide(&mut self, picks: Vec<(String, Choice)>, cx: &mut Context<Self>) {
        self.syncs.page.notice = None;
        self.sync_do(Job::Step(Step::Decide(picks)), cx);
    }

    fn sync_send(&mut self, cx: &mut Context<Self>) {
        let go = Go {
            send: true,
            ..Go::default()
        };
        self.sync_do(
            Job::Pass {
                go,
                rewrite: false,
                by_hand: true,
            },
            cx,
        );
    }

    fn sync_ask(&mut self, ask: Option<Ask>, cx: &mut Context<Self>) {
        self.syncs.page.ask = ask;
        cx.notify();
    }

    /// The first (`0`) or second answer of the open question.
    fn sync_answer(&mut self, second: bool, cx: &mut Context<Self>) {
        let Some(ask) = self.syncs.page.ask.take() else {
            return;
        };
        let job = match (ask, second) {
            (Ask::TakeBack, _) => Job::Step(Step::TakeBack),
            (Ask::Revert, _) => Job::Step(Step::Revert),
            (Ask::Remove { dev, .. }, false) => {
                self.sync_do(Job::pass(), cx);
                Job::NewKey { remove: Some(dev) }
            }
            (Ask::Remove { dev, .. }, true) => Job::Remove(dev),
            (Ask::NewKey, _) => {
                self.sync_do(Job::pass(), cx);
                Job::NewKey { remove: None }
            }
            (Ask::Stop, second) => Job::Stop { delete: !second },
        };
        self.sync_do(job, cx);
        cx.notify();
    }

    // --- Drawing ---

    /// How many things wait for the person.
    fn sync_waiting(&self) -> usize {
        self.syncs.report.rows.len() + usize::from(self.syncs.report.ask.is_some())
    }

    /// The right side of the settings row.
    pub(super) fn sync_status(&self) -> String {
        if !self.syncs.on || unavailable().is_some() {
            return tr!(ctx = "setting value", "Off").into();
        }
        match self.sync_waiting() {
            0 => tr!(ctx = "setting value", "On").into(),
            n => trn!(n = n, one = "{n} to review", other = "{n} to review"),
        }
    }

    /// A quiet segment of the status bar: something waits, or sync has stopped. Never a dialog.
    pub(super) fn sync_indicator(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.syncs.on {
            return None;
        }
        let trouble = (self.syncs.trouble.as_ref()).is_some_and(|t| *t != Trouble::NoFolder);
        let text: String = match self.sync_waiting() {
            0 if trouble => tr!("Sync has stopped").into(),
            0 => return None,
            n => trn!(
                n = n,
                one = "Sync: {n} to review",
                other = "Sync: {n} to review"
            ),
        };
        Some(
            focusable_flat(div().id("sync-indicator"))
                .debug_selector(|| "sync-indicator".into())
                .role(gpui::Role::Button)
                .h(px(20.0))
                .px_2()
                .flex()
                .flex_none()
                .items_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .text_color(c(color::TEXT_SECONDARY))
                .tooltip(crate::files_panel::tip(tr!("Open Settings > Sync"), &[]))
                .on_click(cx.listener(|ws, _, window, cx| {
                    ws.open_settings(window, cx);
                    ws.show_settings_section("Sync", cx); // l10n: not-ui key
                }))
                .child(text)
                .into_any_element(),
        )
    }

    fn sync_button(
        &self,
        id: impl Into<gpui::SharedString>,
        label: impl Into<gpui::SharedString>,
        kind: ButtonKind,
        cx: &mut Context<Self>,
        click: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
    ) -> gpui::AnyElement {
        let id: gpui::SharedString = id.into();
        let name = id.to_string();
        Self::button_kind(id, "", label, kind)
            .debug_selector(move || name)
            .on_click(cx.listener(move |ws, _, _, cx| click(ws, cx)))
            .into_any_element()
    }

    /// The card under the row.
    pub(super) fn sync_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let card = div()
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(1))
            .flex()
            .flex_col();
        if let Some(why) = unavailable() {
            return card
                .child(line().border_b_0().child(words(why, color::TEXT_SECONDARY)))
                .into_any_element();
        }
        let p = &self.syncs.page;
        let mut card = card;
        if let Some((text, bad)) = &p.notice {
            let col = if *bad { color::WARN } else { color::TEXT };
            card = card.child(
                line()
                    .debug_selector(|| "sync-notice".into())
                    .child(words(text.clone(), col)),
            );
        }
        if let Some(key) = &p.key {
            card = card.child(self.sync_key_box(key, true, cx));
        }
        let rest = if self.syncs.on {
            self.sync_connected(cx)
        } else {
            self.sync_setup(cx)
        };
        card.children(rest).into_any_element()
    }

    /// The passphrase, to be written down.
    fn sync_key_box(
        &self,
        key: &Zeroizing<String>,
        hide: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let copy = key.clone();
        line()
            .debug_selector(|| "sync-key".into())
            .child(
                div()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(color::TEXT))
                    .child(key.to_string()),
            )
            .child(self.sync_button(
                "sync-key-copy",
                tr!(ctx = "sync", "Copy"),
                ButtonKind::Secondary,
                cx,
                move |ws, cx| {
                    let done = crate::secret_copy::copy(&copy, cx);
                    ws.syncs.page.notice = Some((crate::secret_copy::words(done).into(), !done));
                    cx.notify();
                },
            ))
            .when(hide, |d| {
                d.child(self.sync_button(
                    "sync-key-hide",
                    tr!("Hide"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| {
                        ws.syncs.page.key = None;
                        cx.notify();
                    },
                ))
            })
            .child(small(tr!(
                safety,
                "This is the passphrase of the sync folder. Every other computer needs it once. Keep it in a password manager: whoever has it and the folder can read your sessions and send changes to your computers."
            )))
    }

    fn sync_setup(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        match &self.syncs.page.setup {
            Setup::No => {
                out.push(
                    line()
                        .child(words(
                            tr!("Your sessions, folders, environment labels and snippets on all your computers, through a folder you choose: iCloud Drive, OneDrive, Dropbox, Syncthing or a network share. The files in it are encrypted; there is no account and no server of ours."),
                            color::TEXT,
                        ))
                        .child(small(tr!(
                            safety,
                            "Never synced: passwords, keys, known hosts, port forwards, commands and programs that start by themselves. A change that would send a session to another host or guard it less waits for you."
                        )))
                        .into_any_element(),
                );
                out.push(
                    line()
                        .border_b_0()
                        .child(self.sync_button(
                            "sync-choose",
                            tr!(ctx = "sync", "Choose folder…"),
                            ButtonKind::Secondary,
                            cx,
                            |ws, cx| ws.sync_choose(false, cx),
                        ))
                        .into_any_element(),
                );
            }
            Setup::Wait(_) => out.push(
                line()
                    .border_b_0()
                    .child(words(tr!("Working\u{2026}"), color::TEXT_SECONDARY))
                    .when(!self.syncs.busy, |d| {
                        d.child(self.sync_button(
                            "sync-cancel",
                            tr!(ctx = "sync", "Cancel"),
                            ButtonKind::Ghost,
                            cx,
                            |ws, cx| ws.sync_cancel(cx),
                        ))
                    })
                    .into_any_element(),
            ),
            Setup::Type { dir, error } => {
                out.push(
                    line()
                        .child(words(
                            tr!(
                                "Other computers use {folder}. Type the passphrase that MyXterm showed on the first one. There it is under Settings > Sync.",
                                folder = dir.display()
                            ),
                            color::TEXT,
                        ))
                        .into_any_element(),
                );
                if let Some(e) = error {
                    out.push(
                        line()
                            .child(words(e.clone(), color::WARN))
                            .into_any_element(),
                    );
                }
                out.push(
                    line()
                        .border_b_0()
                        .child(
                            div()
                                .w(px(320.0))
                                .max_w_full()
                                .children(self.syncs.page.input.clone()),
                        )
                        .child(self.sync_button(
                            "sync-type",
                            tr!(ctx = "sync", "Continue"),
                            ButtonKind::Secondary,
                            cx,
                            |ws, cx| ws.sync_type(cx),
                        ))
                        .child(self.sync_button(
                            "sync-cancel",
                            tr!(ctx = "sync", "Cancel"),
                            ButtonKind::Ghost,
                            cx,
                            |ws, cx| ws.sync_cancel(cx),
                        ))
                        .into_any_element(),
                );
            }
            Setup::Ready(r) => {
                out.push(
                    line()
                        .child(words(
                            tr!(ctx = "sync", "Folder: {folder}", folder = r.dir.display()),
                            color::TEXT,
                        ))
                        .into_any_element(),
                );
                if r.new {
                    out.push(
                        self.sync_key_box(&r.joining.passphrase, false, cx)
                            .into_any_element(),
                    );
                }
                let mut lines = line().debug_selector(|| "sync-preview".into());
                for l in preview_lines(&r.preview) {
                    lines = lines.child(words(l, color::TEXT));
                }
                out.push(lines.into_any_element());
                if r.preview.alike > 0 || r.link {
                    let text = if r.link {
                        tr!("Sessions with the same type, host, port and user are taken as one session.")
                            .to_owned()
                    } else {
                        trn!(
                            n = r.preview.alike,
                            one = "{n} session here has the same type, host, port and user as one in the folder, but another name or folder.",
                            other = "{n} sessions here have the same type, host, port and user as one in the folder, but another name or folder."
                        )
                    };
                    let label = if r.link {
                        tr!(button, "Keep them apart")
                    } else {
                        tr!(button, "Take them as one")
                    };
                    out.push(
                        line()
                            .child(words(text, color::TEXT))
                            .child(self.sync_button(
                                "sync-link",
                                label,
                                ButtonKind::Ghost,
                                cx,
                                |ws, cx| ws.sync_link(cx),
                            ))
                            .into_any_element(),
                    );
                }
                let label = if r.new {
                    tr!(button, "I have saved it. Connect")
                } else {
                    tr!(button, ctx = "sync", "Connect")
                };
                out.push(
                    line()
                        .border_b_0()
                        .child(self.sync_button(
                            "sync-connect",
                            label,
                            ButtonKind::Primary,
                            cx,
                            |ws, cx| ws.sync_connect(cx),
                        ))
                        .child(self.sync_button(
                            "sync-cancel",
                            tr!(button, ctx = "sync question", "Cancel"),
                            ButtonKind::Ghost,
                            cx,
                            |ws, cx| ws.sync_cancel(cx),
                        ))
                        .child(small(tr!(
                            "A backup of your settings is made first. Nothing was written so far."
                        )))
                        .into_any_element(),
                );
            }
        }
        out
    }

    fn sync_connected(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let s = &self.syncs;
        let r = &s.report;
        let mut out = Vec::new();
        // One sentence for the state.
        let (text, col) = match &s.trouble {
            _ if s.busy => (tr!("Syncing\u{2026}").into(), color::TEXT_SECONDARY),
            Some(t) => (trouble_text(t), color::WARN),
            None => (
                match s.at {
                    Some(at) if r.unsent => tr!(
                        "Checked at {date}. Changes made here are not in the folder yet.",
                        date = when(at)
                    ),
                    Some(at) => tr!("Up to date. Checked at {date}.", date = when(at)),
                    None => tr!("Not checked yet.").into(),
                },
                color::TEXT,
            ),
        };
        let folder = s.core.as_ref().map(|c| c.sync.state.folder.clone());
        let mut head = line()
            .debug_selector(|| "sync-state".into())
            .child(words(text, col));
        if let Some(f) = folder {
            head = head.child(small(tr!(ctx = "sync", "Folder: {folder}", folder = f)));
        }
        if !s.busy {
            head = head.child(self.sync_button(
                "sync-now",
                tr!("Sync now"),
                ButtonKind::Secondary,
                cx,
                |ws, cx| {
                    let job = Job::Pass {
                        go: Go::default(),
                        rewrite: false,
                        by_hand: true,
                    };
                    ws.sync_do(job, cx);
                },
            ));
            if matches!(
                s.trouble,
                Some(Trouble::NoFolder | Trouble::Emptied | Trouble::Folder(_))
            ) {
                head = head.child(self.sync_button(
                    "sync-again",
                    tr!(ctx = "sync", "Choose folder…"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| ws.sync_choose(true, cx),
                ));
            }
            if s.trouble == Some(Trouble::Emptied) {
                head = head.child(self.sync_button(
                    "sync-rewrite",
                    tr!(button, "Write my data again"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| {
                        let job = Job::Pass {
                            go: Go::default(),
                            rewrite: true,
                            by_hand: true,
                        };
                        ws.sync_do(job, cx);
                    },
                ));
            }
        }
        out.push(head.into_any_element());
        if r.missing > 0 {
            out.push(
                line()
                    .child(words(missing_text(r.missing), color::TEXT_SECONDARY))
                    .into_any_element(),
            );
        }
        if let Some(t) = r.ask {
            let what = [
                (t.gone > 0).then(|| {
                    trn!(
                        n = t.gone,
                        one = "{n} item is gone here.",
                        other = "{n} items are gone here."
                    )
                }),
                (t.changed > 0).then(|| {
                    trn!(
                        n = t.changed,
                        one = "{n} item was changed here.",
                        other = "{n} items were changed here."
                    )
                }),
            ];
            let what: Vec<String> = what.into_iter().flatten().collect();
            let row = line().debug_selector(|| "sync-ask".into()).child(words(
                tr!(
                    safety,
                    "{what} That is a lot at once, so nothing was sent. Send it to your other computers?",
                    what = what.join(" ")
                ),
                color::TEXT,
            ));
            out.push(if s.page.ask == Some(Ask::Revert) {
                row.child(words(
                    tr!("Your sessions, labels and snippets here become again what they were at the last sync. A backup is made first."),
                    color::TEXT,
                ))
                .children(self.sync_answers(tr!(button, "Bring them back"), None, cx))
                .into_any_element()
            } else {
                row.child(self.sync_button(
                    "sync-send",
                    tr!(button, "Send"),
                    ButtonKind::Secondary,
                    cx,
                    |ws, cx| ws.sync_send(cx),
                ))
                .child(self.sync_button(
                    "sync-revert",
                    tr!(button, "Bring back the last sync…"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| ws.sync_ask(Some(Ask::Revert), cx),
                ))
                .into_any_element()
            });
        }
        self.sync_rows(&mut out, cx);
        for (i, pc) in r.computers.iter().enumerate() {
            out.push(self.sync_computer(i, pc, cx));
        }
        if (r.computers.iter()).any(|c| c.status == Status::OtherKey) {
            out.push(
                line()
                    .child(words(
                        tr!("If the passphrase was changed on another computer, type the new one here."),
                        color::TEXT,
                    ))
                    .child(div().w(px(320.0)).max_w_full().children(s.page.input.clone()))
                    .child(self.sync_button(
                        "sync-retype",
                        tr!(ctx = "sync", "Continue"),
                        ButtonKind::Secondary,
                        cx,
                        |ws, cx| {
                            let typed = ws.sync_typed(cx);
                            ws.syncs.page.notice = None;
                            ws.sync_do(Job::Retype(typed), cx);
                        },
                    ))
                    .into_any_element(),
            );
        }
        if r.hidden > 0 {
            out.push(
                line()
                    .child(words(
                        trn!(
                            n = r.hidden,
                            one = "{n} item is left out on this computer.",
                            other = "{n} items are left out on this computer."
                        ),
                        color::TEXT,
                    ))
                    .child(self.sync_button(
                        "sync-unhide",
                        tr!("Ask me again"),
                        ButtonKind::Ghost,
                        cx,
                        |ws, cx| ws.sync_do(Job::Step(Step::Unhide), cx),
                    ))
                    .into_any_element(),
            );
        }
        if r.unfit > 0 {
            out.push(
                line()
                    .child(words(unfit_text(r.unfit), color::TEXT_SECONDARY))
                    .into_any_element(),
            );
        }
        if r.full > 0 {
            out.push(
                line()
                    .debug_selector(|| "sync-full".into())
                    .child(words(full_text(r.full), color::TEXT))
                    .into_any_element(),
            );
        }
        if let Some(last) = &r.back {
            let row = line()
                .debug_selector(|| "sync-back".into())
                .child(words(back_text(last), color::TEXT));
            out.push(if s.page.ask == Some(Ask::TakeBack) {
                row.child(words(back_means(last), color::TEXT))
                    .children(self.sync_answers(tr!(button, "Take back"), None, cx))
                    .into_any_element()
            } else {
                row.child(self.sync_button(
                    "sync-take-back",
                    tr!(button, "Take back…"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| ws.sync_ask(Some(Ask::TakeBack), cx),
                ))
                .into_any_element()
            });
        }
        out.push(self.sync_foot(cx));
        out
    }

    /// The answers to the open question; the second one is the lesser choice.
    fn sync_answers(
        &self,
        first: &'static str,
        second: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut out =
            vec![
                self.sync_button("sync-yes", first, ButtonKind::Secondary, cx, |ws, cx| {
                    ws.sync_answer(false, cx)
                }),
            ];
        if let Some(label) = second {
            out.push(
                self.sync_button("sync-second", label, ButtonKind::Ghost, cx, |ws, cx| {
                    ws.sync_answer(true, cx)
                }),
            );
        }
        out.push(self.sync_button(
            "sync-no",
            tr!(button, ctx = "sync question", "Cancel"),
            ButtonKind::Ghost,
            cx,
            |ws, cx| ws.sync_ask(None, cx),
        ));
        out
    }

    fn sync_foot(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let foot = line().border_b_0();
        match &self.syncs.page.ask {
            Some(Ask::Stop) => foot
                .child(words(
                    tr!("Stop syncing on this computer? Your sessions stay here. The other computers keep theirs."),
                    color::TEXT,
                ))
                .children(self.sync_answers(
                    tr!(button, "Stop and delete its file"),
                    Some(tr!(button, "Stop and leave its file")),
                    cx,
                ))
                .into_any_element(),
            Some(Ask::NewKey) => foot
                .child(words(
                    tr!(
                        safety,
                        "Make a new passphrase? Every other computer stops syncing until you type the new one there. Whoever had the old one can still read copies of the old files."
                    ),
                    color::TEXT,
                ))
                .children(self.sync_answers(tr!(button, "Make a new passphrase"), None, cx))
                .into_any_element(),
            _ => foot
                .child(self.sync_button(
                    "sync-show-key",
                    tr!(button, "Show passphrase"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| ws.sync_do(Job::ShowKey, cx),
                ))
                .child(self.sync_button(
                    "sync-new-key",
                    tr!(button, "New passphrase…"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| ws.sync_ask(Some(Ask::NewKey), cx),
                ))
                .child(self.sync_button(
                    "sync-stop",
                    tr!(button, "Stop syncing…"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| ws.sync_ask(Some(Ask::Stop), cx),
                ))
                .into_any_element(),
        }
    }

    fn sync_computer(&self, i: usize, pc: &Computer, cx: &mut Context<Self>) -> gpui::AnyElement {
        let name = if pc.name.is_empty() {
            pc.file.chars().take(12).collect()
        } else {
            pc.name.clone()
        };
        let col = match pc.status {
            Status::Read(_) => color::TEXT_SECONDARY,
            _ => color::WARN,
        };
        let row = line()
            .debug_selector(move || format!("sync-computer-{i}"))
            .child(
                div()
                    .min_w(px(150.0))
                    .text_color(c(color::TEXT))
                    .child(name.clone()),
            )
            .child(words(status_text(pc), col));
        if pc.dev.is_empty() {
            return row.into_any_element();
        }
        let ask = Ask::Remove {
            dev: pc.dev.clone(),
            name: name.clone(),
        };
        if self.syncs.page.ask.as_ref() == Some(&ask) {
            return row
                .child(words(
                    tr!(
                        safety,
                        "Remove {name}? What it has stays on it. Only a new passphrase keeps it out: without one it writes its file again when it syncs next.",
                        name = name
                    ),
                    color::TEXT,
                ))
                .children(self.sync_answers(
                    tr!(button, "Remove and make a new passphrase"),
                    Some(tr!(button, "Only remove its file")),
                    cx,
                ))
                .into_any_element();
        }
        row.child(self.sync_button(
            format!("sync-remove-{i}"),
            tr!(button, ctx = "sync", "Remove…"),
            ButtonKind::Ghost,
            cx,
            move |ws, cx| ws.sync_ask(Some(ask.clone()), cx),
        ))
        .into_any_element()
    }

    /// The waiting list.
    fn sync_rows(&self, out: &mut Vec<gpui::AnyElement>, cx: &mut Context<Self>) {
        let rows = &self.syncs.report.rows;
        if rows.is_empty() {
            return;
        }
        let (picks, left) = bulk(rows);
        let mut head = line().debug_selector(|| "sync-waiting".into()).child(words(
            trn!(
                n = rows.len(),
                one = "{n} change waits for you. Until you decide, everything works as before.",
                other = "{n} changes wait for you. Until you decide, everything works as before."
            ),
            color::TEXT,
        ));
        if !picks.is_empty() {
            let label = trn!(
                safety,
                n = picks.len(),
                one = "Take {n} change",
                other = "Take {n} changes"
            );
            head = head.child(self.sync_button(
                "sync-bulk",
                label,
                ButtonKind::Secondary,
                cx,
                move |ws, cx| ws.sync_decide(picks.clone(), cx),
            ));
            if left > 0 {
                head = head.child(small(trn!(
                    safety,
                    n = left,
                    one = "This leaves {n} change that needs a decision of its own.",
                    other = "This leaves {n} changes that need a decision of their own."
                )));
            }
        }
        out.push(head.into_any_element());
        let shown = if self.syncs.page.all { MOST } else { SHOWN };
        for (i, row) in rows.iter().take(shown).enumerate() {
            out.push(self.sync_row(i, row, cx));
        }
        if rows.len() > SHOWN {
            let label = show_label(self.syncs.page.all, rows.len().min(MOST));
            out.push(
                line()
                    .child(
                        self.sync_button("sync-all", label, ButtonKind::Ghost, cx, |ws, cx| {
                            ws.syncs.page.all = !ws.syncs.page.all;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }
    }

    fn sync_row(&self, i: usize, r: &Row, cx: &mut Context<Self>) -> gpui::AnyElement {
        let kind = match r.what {
            What::Session => "",
            What::Label => tr!(ctx = "sync row", "Environment label"),
            What::Folder => tr!(ctx = "sync row", "Folder"),
            What::Snippet => tr!(ctx = "sync row", "Snippet"),
        };
        let mut title = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .when(r.prod, |d| d.child(env_plate("prod", true)))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(color::TEXT))
                    .child(r.name.clone()),
            );
        for t in [kind, r.folder.as_str()] {
            if !t.is_empty() && t != r.name {
                title = title.child(small(t.to_owned()));
            }
        }
        if r.conflict {
            title = title.child(small(tr!("Changed here and on another computer")));
        } else if r.deleted {
            title = title.child(small(tr!("Deleted on this computer")));
        } else if !r.here {
            title = title.child(small(tr!("Not on this computer")));
        }
        let mut row = line()
            .debug_selector(move || format!("sync-row-{i}"))
            .child(title);
        for reason in r.reasons.iter().take(FIELDS) {
            row = row.child(words(reason_text(reason), color::TEXT));
        }
        for (n, o) in r.offers.iter().enumerate() {
            row = row.child(words(source_text(o), color::TEXT_SECONDARY));
            let (main, free): (Vec<&Change>, Vec<&Change>) =
                o.changes.iter().partition(|ch| ch.main);
            for (at, ch) in (main.iter().chain(free.iter().take(FIELDS))).enumerate() {
                let field = field_name(ch.field);
                let text = if r.here || !ch.old.is_empty() {
                    format!("{field}: {} \u{2192} {}", value(&ch.old), value(&ch.new))
                } else {
                    format!("{field}: {}", value(&ch.new))
                };
                row = row.child(
                    words(text, color::TEXT)
                        .debug_selector(move || format!("sync-field-{i}-{n}-{at}"))
                        .pl_3(),
                );
            }
            if free.len() > FIELDS {
                row = row.child(small(trn!(
                    n = free.len() - FIELDS,
                    one = "and {n} more field",
                    other = "and {n} more fields"
                )));
            }
            if n == 0 && !r.adds.is_empty() {
                row = row.child(words(adds_text(&r.adds), color::TEXT));
                let password =
                    r.adds.contains(&Add::Credential) || r.adds.contains(&Add::ProxyCredential);
                if password && r.reasons.contains(&Reason::Route) {
                    row = row.child(small(tr!(
                        safety,
                        "The saved password is taken off the session when you take this: it was saved for the other place. Pick it again in the session editor."
                    )));
                }
            }
            let tunnels = r.adds.iter().any(|a| matches!(a, Add::Tunnels(_)));
            if tunnels && !o.gone && (!r.here || r.reasons.contains(&Reason::Route)) {
                row = row.child(small(tr!(
                    safety,
                    "When you take this, tunnels through it don't start by themselves any more and accept only this computer."
                )));
            }
            let label = match (o.gone, r.here) {
                (true, _) => tr!(button, "Delete it here too"),
                (false, true) => tr!(button, "Take theirs"),
                (false, false) => tr!(button, ctx = "sync", "Add"),
            };
            let pick = (r.key.clone(), Choice::Theirs(o.hash.clone()));
            row = row.child(self.sync_button(
                format!("sync-take-{i}-{n}"),
                label,
                ButtonKind::Secondary,
                cx,
                move |ws, cx| ws.sync_decide(vec![pick.clone()], cx),
            ));
        }
        let label = if r.here {
            tr!(button, "Keep mine")
        } else if r.deleted {
            // The answer goes to the other computers too: the item ends there as well.
            tr!(button, "Keep it deleted everywhere")
        } else {
            tr!(button, "Leave it out here")
        };
        let pick = (r.key.clone(), Choice::Mine);
        row.child(self.sync_button(
            format!("sync-keep-{i}"),
            label,
            ButtonKind::Ghost,
            cx,
            move |ws, cx| ws.sync_decide(vec![pick.clone()], cx),
        ))
        .into_any_element()
    }
}

/// A row of the card.
fn line() -> gpui::Div {
    div()
        .px_4()
        .py_2()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_1()
        .border_b_1()
        .border_color(c(color::SEPARATOR))
}

/// A sentence of its own.
fn words(text: impl Into<gpui::SharedString>, col: u32) -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .text_color(c(col))
        .child(text.into())
}

fn small(text: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .min_w_0()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::TEXT_SECONDARY))
        .child(text.into())
}

#[cfg(test)]
#[path = "sync_page_tests.rs"]
mod tests;
