//! A picture or files pasted into (or dropped on) a terminal pane (XFER-105): the card, the upload and the path at the
//! prompt.
//!
//! What a clipboard means, the folder's rules, the quoting and "may the path still be typed" are decided in
//! `myxterm-paste-upload`; the bytes go through the pane's own file connection and its transfer queue
//! ([`crate::file_conn::FileConn::upload_new`]). Here: the card over the grid, its keys, and the wiring. Nothing is
//! uploaded without a press on the card, PROD needs two, and Enter is never sent.

use super::zmodem_card::{button, human};
use super::{Identity, TerminalEvent, TerminalView};
use crate::file_conn::{Conn, ConnEvent, FileConn, Outcome};
use crate::files_panel::{TermFolder, bound_after_hostname, term_folder};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{c, color, size};
use gpui::{
    App, ClipboardEntry, ClipboardItem, Context, Entity, Focusable, FontWeight, IntoElement,
    KeyDownEvent, RenderImage, Subscription, Task, Window, div, img, prelude::*, px,
};
use myxterm_files::Fresh;
use myxterm_l10n::{tr, trn};
use myxterm_paste_upload::flow::{self, End, Moment, Shell, Uploads, Why};
use myxterm_paste_upload::picture::{self, Refused};
use myxterm_paste_upload::place::{self, BadFolder};
use myxterm_paste_upload::quote::{self, Rules};
use myxterm_paste_upload::stage::Staged;
use myxterm_paste_upload::{Content, MAX_ITEMS};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The second press on PROD counts only after this long (as on the ZMODEM card).
const ARM: Duration = Duration::from_millis(1000);
/// Names shown on the card; the rest are counted.
const LISTED: usize = 5;

/// One pasted file or folder.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    path: PathBuf,
    name: String,
    /// `None`: a folder.
    size: Option<u64>,
}

struct Shot {
    staged: Option<Staged>,
    name: String,
    size: u64,
    width: u32,
    height: u32,
    thumb: Option<Arc<RenderImage>>,
}

enum What {
    /// Being looked at, away from the interface's thread.
    Reading,
    Files(Vec<Item>),
    Picture(Shot),
}

enum Step {
    /// The card asks (or still finds out where to).
    Asking,
    /// Nothing can be done here: why.
    Refused(String),
    Running,
    /// It arrived, and this is offered to copy: the text, and why it wasn't typed.
    Offer(String, Why),
}

pub(super) struct PasteUpload {
    what: What,
    step: Step,
    /// A picture pasted into a local shell: saved here, nothing is uploaded.
    local: bool,
    fc: Option<Entity<FileConn>>,
    folder: Option<Entity<TextInput>>,
    /// The private folder MyXterm would make, as long as the field says so.
    private: Option<String>,
    shell: Shell,
    /// What is asked of the server now, so an answer to somebody else's question is left alone.
    asked: Asked,
    armed: Option<Instant>,
    note: Option<String>,
    start: Moment,
    uploads: Uploads,
    subs: Vec<Subscription>,
    _task: Task<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Nothing,
    TermFolder,
    TempFolder,
}

impl PasteUpload {
    fn new(local: bool) -> PasteUpload {
        PasteUpload {
            what: What::Reading,
            step: Step::Asking,
            local,
            fc: None,
            folder: None,
            private: None,
            shell: Shell::Here,
            asked: Asked::Nothing,
            armed: None,
            note: None,
            start: Moment {
                typed: 0,
                session: 0,
                connection: 0,
            },
            uploads: Uploads::default(),
            subs: Vec::new(),
            _task: Task::ready(()),
        }
    }

    /// Everything the press needs is known.
    fn ready(&self) -> bool {
        matches!(self.step, Step::Asking)
            && !matches!(self.what, What::Reading)
            && (self.local || self.folder.is_some())
    }

    /// Frees the small picture's place on the graphics card.
    fn release(self, cx: &mut App) {
        if let What::Picture(Shot {
            thumb: Some(image), ..
        }) = self.what
        {
            cx.drop_image(image, None);
        }
    }
}

fn bad_folder(why: BadFolder) -> &'static str {
    match why {
        BadFolder::Empty => tr!("Type a folder on the server."),
        BadFolder::NotAbsolute => tr!("The folder has to start with / or ~."),
        BadFolder::Unusable => tr!("That can't be a folder: it has characters that don't show."),
    }
}

fn why_not_typed(why: Why) -> &'static str {
    match why {
        Why::Typed => tr!(
            "It isn't typed at the prompt because something was typed in this terminal meanwhile."
        ),
        Why::Reconnected => {
            tr!("It isn't typed at the prompt because this terminal has another connection now.")
        }
        Why::CannotType => {
            tr!("It isn't typed at the prompt because this terminal can't take input right now.")
        }
        Why::Elsewhere => tr!(
            safety,
            "It isn't typed at the prompt because the shell here seems to be on another machine or in a container."
        ),
        Why::WindowsHost => tr!(
            "It isn't typed at the prompt because MyXterm can't tell which shell runs on a Windows host."
        ),
        Why::NoQuoting => {
            tr!("It isn't typed at the prompt because this shell can't quote such a name safely.")
        }
    }
}

/// The files of a paste, looked at. `Err`: what is wrong, for the card.
fn look_at(paths: Vec<PathBuf>) -> Result<Vec<Item>, String> {
    if paths.len() > MAX_ITEMS {
        return Err(tr!(
            "That's more than {max} files at once. The Files panel takes any number: drop them there.",
            max = MAX_ITEMS
        ));
    }
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let name = path.file_name().and_then(|n| n.to_str()).map(str::to_owned);
        let Some(name) = name.filter(|n| !n.chars().any(char::is_control)) else {
            return Err(tr!(
                "{name} has a name that can't be typed at a prompt. Rename it, or use the Files panel.",
                name = path.display().to_string().escape_debug()
            ));
        };
        let meta = std::fs::metadata(&path)
            .map_err(|e| tr!("{name} can't be read: {why}", name = name, why = e))?;
        items.push(Item {
            path,
            name,
            size: (!meta.is_dir()).then_some(meta.len()),
        });
    }
    Ok(items)
}

/// The clipboard's picture as a private file on this computer, with its small copy.
fn take_picture(bytes: Vec<u8>, stamp: String) -> Result<Shot, String> {
    let p = picture::prepare(bytes).map_err(|why| match why {
        Refused::TooLarge => tr!(
            "The picture on the clipboard is too large: at most 40 megapixels and {size}.",
            size = human(picture::MAX_FILE as u64)
        ),
        Refused::Unreadable => {
            tr!("The picture on the clipboard can't be read. Save it as a file and paste that.")
                .to_string()
        }
    })?;
    let name = place::picture_name(&stamp, p.extension);
    let staged = Staged::write(&std::env::temp_dir(), &name, &p.bytes).map_err(|e| {
        tr!(
            "The picture can't be saved on this computer: {why}",
            why = e
        )
    })?;
    Ok(Shot {
        staged: Some(staged),
        name,
        size: p.bytes.len() as u64,
        width: p.width,
        height: p.height,
        thumb: image::RgbaImage::from_raw(p.thumb.width, p.thumb.height, p.thumb.bgra)
            .map(|i| Arc::new(RenderImage::new([image::Frame::new(i)]))),
    })
}

impl TerminalView {
    /// What was pasted: text comes back for the paste path; files and pictures are taken care of here.
    pub(super) fn pasted_content(
        &mut self,
        item: Option<ClipboardItem>,
        mouse: bool,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let item = item?;
        let mut files = Vec::new();
        let (mut text, mut picture) = (false, false);
        for e in item.entries() {
            match e {
                ClipboardEntry::ExternalPaths(p) => files.extend(p.paths().iter().cloned()),
                ClipboardEntry::String(s) => text |= !s.text().is_empty(),
                ClipboardEntry::Image(i) => picture |= !i.bytes.is_empty(),
            }
        }
        match myxterm_paste_upload::choose(!files.is_empty(), text, picture)? {
            Content::Text => return item.text(),
            Content::Files => self.paste_files(files, mouse, cx),
            Content::Picture => {
                let bytes = item.into_entries().find_map(|e| match e {
                    ClipboardEntry::Image(i) => Some(i.bytes),
                    _ => None,
                });
                self.paste_picture(bytes.unwrap_or_default(), cx);
            }
        }
        None
    }

    /// Whether a paste of files or a picture may open its card now; the same guards as a text paste.
    fn upload_may_open(&mut self, cx: &mut Context<Self>) -> bool {
        if crate::held_key::rests(cx) {
            return false;
        }
        self.left_at = None;
        if self.exited
            || self.link_card.is_some()
            || self.link_focus.is_some()
            || self.pending_paste.is_some()
            || (self.upload.as_ref())
                .is_some_and(|u| matches!(u.step, Step::Running) || matches!(u.step, Step::Asking))
        {
            return false;
        }
        if self.input_blocked(cx) {
            self.input_held_back(cx);
            return false;
        }
        if self.locked_out(cx) {
            return false;
        }
        self.close_upload(cx);
        true
    }

    /// Files from the file manager, pasted or dropped on the pane.
    pub(super) fn paste_files(&mut self, paths: Vec<PathBuf>, mouse: bool, cx: &mut Context<Self>) {
        if paths.is_empty() || !self.upload_may_open(cx) {
            return;
        }
        if let Identity::Local { shell } = &self.identity {
            // Nothing to upload: the shell can reach them. Typed as a paste is, never with Enter.
            let shell = quote::Local::of(shell, cfg!(windows));
            let words: Option<Vec<String>> = (paths.iter())
                .map(|p| p.to_str().and_then(|p| shell.word(p)))
                .collect();
            match words {
                Some(words) => self.paste_from(Some(words.join(" ")), mouse, false, cx),
                None => {
                    let shown: Vec<String> =
                        paths.iter().map(|p| p.display().to_string()).collect();
                    let mut u = PasteUpload::new(true);
                    u.step = Step::Offer(shown.join("\n"), Why::NoQuoting);
                    self.upload = Some(u);
                }
            }
            cx.notify();
            return;
        }
        if !self.open_upload(cx) {
            return;
        }
        let look = cx.background_spawn(async move { look_at(paths) });
        self.read_then(cx, async move { look.await.map(What::Files) });
    }

    fn paste_picture(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if !self.upload_may_open(cx) || !self.open_upload(cx) {
            return;
        }
        let stamp = jiff::ZonedDateTime::now()
            .strftime("%Y%m%d-%H%M%S")
            .to_string();
        let shot = cx.background_spawn(async move { take_picture(bytes, stamp) });
        self.read_then(cx, async move { shot.await.map(What::Picture) });
    }

    /// The card is there; `look` says what is on it.
    fn read_then(
        &mut self,
        cx: &mut Context<Self>,
        look: impl Future<Output = Result<What, String>> + 'static,
    ) {
        let task = cx.spawn(async move |this, cx| {
            let what = look.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(u) = &mut v.upload {
                    match what {
                        Ok(what) => u.what = what,
                        Err(why) => u.step = Step::Refused(why),
                    }
                    cx.notify();
                }
            });
        });
        if let Some(u) = &mut self.upload {
            u._task = task;
        }
        cx.notify();
    }

    /// Opens the card for what this pane is. `false`: it only says why nothing can be uploaded here.
    fn open_upload(&mut self, cx: &mut Context<Self>) -> bool {
        let mut u = PasteUpload::new(matches!(self.identity, Identity::Local { .. }));
        let refused = match &self.identity {
            Identity::Local { .. } | Identity::Ssh(_) => None,
            Identity::Telnet { .. } => Some(tr!(
                "Telnet carries only the terminal, so nothing was uploaded. If the host has ZMODEM, run `rz` there and choose the file."
            )),
            Identity::Rlogin(_) => Some(tr!(
                "rlogin and rsh carry only the terminal, so nothing was uploaded."
            )),
            Identity::Serial { .. } => Some(tr!(
                "A serial line carries only the terminal, so nothing was uploaded. If the device has ZMODEM, run `rz` there and choose the file."
            )),
            Identity::Pod { .. } => Some(tr!(
                "MyXterm can't put files into a pod, so nothing was uploaded."
            )),
            Identity::Mosh { .. } => Some(tr!(
                "Mosh carries only the terminal, so nothing was uploaded. Open an SSH session to this host to send files."
            )),
        };
        let goes_on = refused.is_none();
        if let Some(why) = refused {
            u.step = Step::Refused(why.into());
        }
        // The pane may close with the card open.
        u.subs.push(cx.on_release(|v, cx| {
            if let Some(u) = v.upload.take() {
                u.release(cx);
            }
        }));
        self.upload = Some(u);
        if matches!(self.identity, Identity::Ssh(_)) {
            cx.emit(TerminalEvent::FilesWanted);
        }
        cx.notify();
        goes_on
    }

    /// The workspace's answer to [`TerminalEvent::FilesWanted`]: this pane's own file connection.
    pub(crate) fn upload_connection(&mut self, fc: Entity<FileConn>, cx: &mut Context<Self>) {
        let Some(u) = &mut self.upload else { return };
        u.subs.push(cx.subscribe(&fc, Self::on_upload_conn));
        // Progress.
        u.subs.push(cx.observe(&fc, |_, _, cx| cx.notify()));
        u.fc = Some(fc.clone());
        fc.update(cx, |c, cx| {
            // Lost while the terminal's connection lives on: the person asks for it now.
            if matches!(c.conn, Conn::Unavailable(_)) && c.can_reconnect() {
                c.connect(cx);
            }
        });
        self.upload_state(cx);
    }

    fn on_upload_conn(&mut self, fc: Entity<FileConn>, ev: &ConnEvent, cx: &mut Context<Self>) {
        let Some(u) = &mut self.upload else { return };
        match ev {
            ConnEvent::State => {
                if matches!(u.step, Step::Running) && fc.read(cx).epoch() != u.start.connection {
                    u.uploads.all_failed(tr!("the connection ended"));
                    self.upload_over(cx);
                } else {
                    self.upload_state(cx);
                }
            }
            ConnEvent::TermFolder(t) if u.asked == Asked::TermFolder => {
                u.asked = Asked::Nothing;
                match t {
                    myxterm_files::TermFolder::Here(path) => {
                        let path = path.clone();
                        self.suggest_folder(path, cx);
                    }
                    myxterm_files::TermFolder::Elsewhere(_) => {
                        u.shell = Shell::Elsewhere;
                        self.ask_temp_folder(cx);
                    }
                    myxterm_files::TermFolder::Unknown => {
                        // A shell that names another host than this one, and nothing to say otherwise.
                        if self.cwd.is_some() {
                            u.shell = Shell::Elsewhere;
                        }
                        self.ask_temp_folder(cx);
                    }
                }
            }
            ConnEvent::TempFolder(t) if u.asked == Asked::TempFolder => {
                u.asked = Asked::Nothing;
                let own = (t.as_deref()).and_then(|t| place::private_folder(t).ok());
                u.private = own.clone();
                let folder = own.unwrap_or_else(|| fc.read(cx).home.clone());
                self.suggest_folder(folder, cx);
            }
            ConnEvent::TransferEnded(e) => {
                let end = match (fc.read(cx).outcome(e.id), &e.error) {
                    (Some(Outcome::Done(at, _) | Outcome::Folder(at, _, true)), _) => {
                        End::At(at.clone())
                    }
                    (Some(Outcome::Skipped(why)), _) => End::Failed(why.clone()),
                    (_, Some(why)) => End::Failed(why.clone()),
                    _ => End::Cancelled,
                };
                if u.uploads.ended(e.id, end) {
                    self.upload_over(cx);
                }
            }
            _ => {}
        }
    }

    /// The file connection came up, or can't.
    fn upload_state(&mut self, cx: &mut Context<Self>) {
        let Some(u) = &mut self.upload else { return };
        let Some(fc) = u.fc.clone().filter(|_| matches!(u.step, Step::Asking)) else {
            return;
        };
        let refuse = match &fc.read(cx).conn {
            Conn::Starting | Conn::Waiting | Conn::Asking(_) => return,
            Conn::Ready => {
                if u.folder.is_none() && u.asked == Asked::Nothing {
                    self.find_folder(&fc, cx);
                }
                return;
            }
            Conn::Scp(_) => tr!(
                "This host has no SFTP, only SCP, where MyXterm can't make sure that nothing is overwritten. Nothing was uploaded. The Files panel can send single files there."
            )
            .to_string(),
            Conn::NoSftp(why) | Conn::Unavailable(why) | Conn::Unsupported(why) => tr!(
                "This host has no file channel, so nothing was uploaded: {why}",
                why = why
            ),
        };
        u.step = Step::Refused(refuse);
        cx.notify();
    }

    /// Where the shell is, if that is known, on this very host.
    fn find_folder(&mut self, fc: &Entity<FileConn>, cx: &mut Context<Self>) {
        let (home, remote_host) = {
            let c = fc.read(cx);
            (c.home.clone(), c.remote_host.clone())
        };
        let Some(u) = &mut self.upload else { return };
        if place::is_windows(&home) {
            u.shell = Shell::Windows;
            return self.suggest_folder(home, cx);
        }
        let Identity::Ssh(target) = &self.identity else {
            return;
        };
        let told = remote_host.is_some();
        let bound = match remote_host {
            Some(name) => bound_after_hostname(&target.host, name),
            None => vec![target.host.clone()],
        };
        match term_folder(self.cwd.as_ref(), &bound) {
            TermFolder::Here(path) => {
                let path = path.to_string();
                self.suggest_folder(path, cx);
            }
            TermFolder::Elsewhere(_) if told => {
                u.shell = Shell::Elsewhere;
                self.ask_temp_folder(cx);
            }
            _ => {
                u.asked = Asked::TermFolder;
                fc.update(cx, |c, _| c.probe_terminal_folder());
            }
        }
    }

    fn ask_temp_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(u) = &mut self.upload
            && let Some(fc) = &u.fc
        {
            u.asked = Asked::TempFolder;
            fc.update(cx, |c, _| c.temp_folder());
        }
    }

    fn suggest_folder(&mut self, folder: String, cx: &mut Context<Self>) {
        let Some(u) = &mut self.upload else { return };
        let windows = u.shell == Shell::Windows;
        let shown = match windows {
            true => place::windows_spelling(&folder),
            false => folder,
        };
        let field = cx.new(|cx| {
            TextInput::new("", &shown, cx)
                .mono()
                .max_len(4096)
                .accessible(tr!("Folder on the server"), "")
        });
        u.subs.push(cx.subscribe(&field, |v, _, ev, cx| {
            if matches!(ev, InputEvent::Changed)
                && let Some(u) = &mut v.upload
            {
                // The second press is for what the first one showed.
                u.armed = None;
                u.note = None;
                cx.notify();
            }
        }));
        u.folder = Some(field);
        cx.notify();
    }

    fn upload_moment(&self, connection: u64) -> Moment {
        Moment {
            typed: self.inputs,
            session: self.sessions,
            connection,
        }
    }

    /// The card's button, or Enter.
    fn upload_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prod = self.link.prod();
        let Some(u) = self.upload.as_mut().filter(|u| u.ready()) else {
            return;
        };
        u.note = None;
        cx.notify();
        if u.local {
            window.focus(&self.focus, cx);
            return self.insert_saved_picture(cx);
        }
        let (Some(fc), Some(field)) = (u.fc.clone(), &u.folder) else {
            return;
        };
        let typed = field.read(cx).text();
        let dir = match place::folder(&typed, &fc.read(cx).home) {
            Ok(dir) => dir,
            Err(why) => {
                u.note = Some(bad_folder(why).into());
                return;
            }
        };
        if prod {
            match u.armed {
                Some(t) if t.elapsed() >= ARM => {}
                Some(_) => return,
                None => {
                    u.armed = Some(Instant::now());
                    return;
                }
            }
        }
        u.armed = None;
        let (paths, how) = match &u.what {
            What::Reading => return,
            What::Files(items) => (items.iter().map(|i| i.path.clone()).collect(), None),
            What::Picture(shot) => (
                (shot.staged.iter())
                    .map(|s| s.path().to_path_buf())
                    .collect(),
                Some(0o600),
            ),
        };
        let how = Fresh {
            // Windows has no such bits; the folder's own rules apply.
            mode: how.filter(|_| u.shell != Shell::Windows),
            private_folder: u.private.as_ref() == Some(&dir),
        };
        // A picture's file on this computer goes away: "try again" in Files has nothing to send then.
        let again = matches!(u.what, What::Files(_));
        let ids = fc.update(cx, |c, cx| c.upload_new(paths, dir, how, again, cx));
        window.focus(&self.focus, cx);
        let start = self.upload_moment(fc.read(cx).epoch());
        let Some(u) = &mut self.upload else { return };
        if ids.is_empty() {
            u.note = Some(tr!("The file channel is closed. Nothing was uploaded.").into());
            return;
        }
        u.start = start;
        u.uploads = Uploads::new(&ids);
        u.step = Step::Running;
    }

    /// A local shell: the picture stays in a private folder here, and its path goes to the prompt.
    fn insert_saved_picture(&mut self, cx: &mut Context<Self>) {
        let Identity::Local { shell } = &self.identity else {
            return;
        };
        let shell = quote::Local::of(shell, cfg!(windows));
        let Some(u) = &mut self.upload else { return };
        let What::Picture(shot) = &mut u.what else {
            return;
        };
        let Some(path) = shot.staged.take().map(Staged::keep) else {
            return;
        };
        match path.to_str().and_then(|p| shell.word(p)) {
            Some(word) => {
                self.close_upload(cx);
                self.paste_from(Some(word), false, false, cx);
            }
            None => u.step = Step::Offer(path.display().to_string(), Why::NoQuoting),
        }
    }

    /// The last transfer of the paste ended.
    fn upload_over(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(u) = &self.upload else { return };
        let Some(fc) = u.fc.clone() else { return };
        let arrived = u.uploads.arrived();
        let error = u.uploads.error().map(str::to_owned);
        let now = self.upload_moment(fc.read(cx).epoch());
        if arrived.is_empty() {
            let Some(u) = &mut self.upload else { return };
            match error {
                // Cancelled: the person knows.
                None => self.close_upload(cx),
                Some(why)
                    if (now.session, now.connection) == (u.start.session, u.start.connection) =>
                {
                    // The card again, so another folder can be tried.
                    u.note = Some(why);
                    u.step = Step::Asking;
                }
                Some(why) => u.step = Step::Refused(why),
            }
            return;
        }
        let can_type = self.can_take_input(cx)
            && self.pending_paste.is_none()
            && self.link_card.is_none()
            && self.link_focus.is_none()
            && self.marked.is_none()
            && self.slow.is_none();
        let line = match u.shell {
            Shell::Windows => {
                let paths: Vec<String> =
                    arrived.iter().map(|p| place::windows_spelling(p)).collect();
                quote::line(&paths, Rules::Cmd)
            }
            _ => quote::line(&arrived, Rules::Posix),
        };
        let why = flow::may_type(u.start, now, can_type, u.shell);
        let (line, why) = match (line, why) {
            // What the paste guard would ask about is never typed unseen.
            (Some(l), None)
                if crate::paste_guard::check(&l)
                    .needs_confirm(crate::admin::strict_paste(self.link.prod(), self.admin())) =>
            {
                (l, Some(Why::NoQuoting))
            }
            (Some(l), why) => (l, why),
            (None, why) => (arrived.join("\n"), Some(why.unwrap_or(Why::NoQuoting))),
        };
        let complete = u.uploads.complete();
        match why {
            None if complete => {
                self.close_upload(cx);
                self.insert_path(&line, cx);
            }
            why => {
                if let Some(u) = &mut self.upload {
                    u.note = error;
                    u.step = Step::Offer(line, why.unwrap_or(Why::CannotType));
                }
            }
        }
    }

    /// Types the path at the prompt of this pane alone: the other panes of a multi-input group are other hosts, where
    /// the file isn't.
    pub(crate) fn insert_path(&mut self, line: &str, cx: &mut Context<Self>) {
        self.session.scroll_to_bottom();
        self.count_input();
        #[cfg(test)]
        self.written.extend_from_slice(line.as_bytes());
        let session = &self.session;
        self.line_buf.paste(line, || session.cursor_point());
        self.paste_now(line, true, cx);
    }

    pub(super) fn close_upload(&mut self, cx: &mut Context<Self>) {
        if let Some(u) = self.upload.take() {
            u.release(cx);
            cx.notify();
        }
    }

    /// The pane's session ended or a new one starts: a question about it goes; an upload that runs, or a path that is
    /// offered, stays.
    pub(super) fn upload_session_over(&mut self, cx: &mut Context<Self>) {
        let keep = |u: &PasteUpload| matches!(u.step, Step::Running | Step::Offer(..));
        if self.upload.as_ref().is_some_and(|u| !keep(u)) {
            self.close_upload(cx);
        }
    }

    /// The folder field went away with the keyboard in it: back to the terminal. Called at every render.
    pub(super) fn upload_keeps_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = (self.upload.as_ref())
            .filter(|u| matches!(u.step, Step::Asking))
            .and_then(|u| u.folder.as_ref())
            .map(|f| f.focus_handle(cx));
        if let Some(old) = &self.upload_field
            && field.is_none()
            && old.is_focused(window)
        {
            let to = self.focus.clone();
            cx.defer_in(window, move |_, window, cx| window.focus(&to, cx));
        }
        self.upload_field = field;
    }

    /// The card waits for an answer: it has the pane's keys, as the paste card has.
    pub(super) fn upload_asks(&self) -> bool {
        self.upload
            .as_ref()
            .is_some_and(|u| matches!(u.step, Step::Asking))
    }

    /// A key while the terminal has the keyboard. Returns whether the card took it.
    pub(super) fn upload_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(u) = &self.upload else { return false };
        let k = &ev.keystroke;
        match (&u.step, k.key.as_str()) {
            (Step::Asking | Step::Refused(_), "escape") => self.close_upload(cx),
            // As on the reconnect bar: Enter never confirms on PROD, a letter pressed twice does.
            (Step::Asking, "enter") if !ev.is_held && (u.local || !self.link.prod()) => {
                self.upload_go(window, cx)
            }
            (Step::Asking, "u") if !k.modifiers.modified() && !ev.is_held => {
                self.upload_go(window, cx)
            }
            (Step::Asking, "f") if !k.modifiers.modified() && !ev.is_held => {
                if let Some(f) = u.folder.clone() {
                    window.focus(&f.focus_handle(cx), cx);
                }
            }
            (Step::Asking, _) => {}
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Keys in the folder field that the field leaves to the card.
    fn upload_field_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "enter" if !ev.is_held && !self.link.prod() => self.upload_go(window, cx),
            "enter" | "escape" => {
                window.focus(&self.focus, cx);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn upload_cancel(&mut self, cx: &mut Context<Self>) {
        let Some(u) = &self.upload else { return };
        if let Some(fc) = &u.fc {
            let ids: Vec<u64> = u.uploads.waiting().collect();
            fc.update(cx, |c, _| ids.into_iter().for_each(|id| c.cancel(id)));
        }
    }

    /// The card, if there is one.
    pub(super) fn upload_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let u = self.upload.as_ref()?;
        let prod = self.link.prod() && !u.local;
        let host = self.identity.default_title();
        let mut lines: Vec<(String, u32)> = Vec::new();
        let mut buttons: Vec<gpui::Stateful<gpui::Div>> = Vec::new();
        let mut progress = None;
        let mut path = None;
        let mut hint = None;
        let mut field = None;
        let close = |cx: &mut Context<Self>| {
            button("pu-close", tr!(ctx = "zmodem", "Close"), false)
                .on_click(cx.listener(|v, _, _, cx| v.close_upload(cx)))
        };
        let title: String = match &u.step {
            Step::Refused(why) => {
                lines.push((why.clone(), color::TEXT_SECONDARY));
                buttons.push(close(cx));
                tr!("Nothing was uploaded").into()
            }
            Step::Asking => {
                match &u.what {
                    What::Reading => lines.push((
                        tr!("Looking at the clipboard…").into(),
                        color::TEXT_SECONDARY,
                    )),
                    What::Files(items) => {
                        for i in items.iter().take(LISTED) {
                            let size = match i.size {
                                Some(n) => human(n),
                                None => tr!("folder").to_string(),
                            };
                            lines.push((format!("{}  {size}", i.name), color::TEXT));
                        }
                        if items.len() > LISTED {
                            lines.push((
                                tr!("and {more} more", more = items.len() - LISTED),
                                color::TEXT_SECONDARY,
                            ));
                        }
                    }
                    What::Picture(s) => lines.push((
                        format!("{}  {}  {} × {}", s.name, human(s.size), s.width, s.height),
                        color::TEXT,
                    )),
                }
                if u.local {
                    lines.push((
                        tr!("It is saved on this computer, in a temporary folder that only you can open. MyXterm doesn't delete it.").into(),
                        color::TEXT_SECONDARY,
                    ));
                } else {
                    field = Some(u.folder.clone());
                    let own = u.private.is_some()
                        && (u.folder.as_ref())
                            .is_some_and(|f| Some(f.read(cx).text()) == u.private);
                    if own {
                        lines.push((
                            tr!("A new folder that only this login can open. MyXterm doesn't delete it.").into(),
                            color::TEXT_SECONDARY,
                        ));
                    }
                    lines.push((
                        match u.shell {
                            Shell::Here => tr!("Nothing there is replaced: a taken name gets a number. Then the path is typed at the prompt, without Enter.").to_string(),
                            Shell::Windows => tr!("Nothing there is replaced: a taken name gets a number. Then the path is shown here to copy.").to_string(),
                            Shell::Elsewhere => tr!(
                                safety,
                                "The shell here seems to be on another machine or in a container. The file goes to {host}, and its path is shown here to copy.",
                                host = host
                            ),
                        },
                        match u.shell {
                            Shell::Elsewhere => color::WARN,
                            _ => color::TEXT_SECONDARY,
                        },
                    ));
                    if prod {
                        lines.push((
                            if u.armed.is_some() {
                                tr!(
                                    safety,
                                    "PROD {host}: press Upload again to write on this host.",
                                    host = host
                                )
                            } else {
                                tr!(
                                    safety,
                                    "PROD {host}: files will be written on this production host.",
                                    host = host
                                )
                            },
                            color::PROD_TEXT,
                        ));
                    }
                }
                if u.ready() {
                    let label = match (u.local, u.armed.is_some(), u.shell) {
                        (true, ..) => tr!(button, "Save and insert the path"),
                        (_, true, _) => tr!(button, "Upload (confirm)"),
                        (_, _, Shell::Here) => tr!(button, "Upload and insert the path"),
                        _ => tr!(button, "Upload"),
                    };
                    buttons.push(
                        button("pu-go", label, true)
                            .debug_selector(|| "pu-go".into())
                            .on_click(cx.listener(|v, _, window, cx| v.upload_go(window, cx))),
                    );
                    hint = Some(match (u.local, prod) {
                        (true, _) => tr!("Enter: save   ·   Esc: cancel"),
                        (_, false) => {
                            tr!("Enter: upload   ·   F: change the folder   ·   Esc: cancel")
                        }
                        (_, true) => tr!(
                            safety,
                            "U, then U again: upload   ·   F: change the folder   ·   Esc: cancel"
                        ),
                    });
                }
                buttons.push(
                    button(
                        "pu-cancel",
                        tr!(button, ctx = "paste upload", "Cancel"),
                        false,
                    )
                    .on_click(cx.listener(|v, _, window, cx| {
                        window.focus(&v.focus, cx);
                        v.close_upload(cx)
                    })),
                );
                match (&u.what, u.local) {
                    (What::Files(items), _) => trn!(
                        n = items.len(),
                        one = "Upload {n} item to {host}?",
                        other = "Upload {n} items to {host}?",
                        host = host
                    ),
                    (_, true) => tr!("Save the picture from the clipboard?").into(),
                    (What::Picture(_), _) => tr!(
                        "Upload the picture from the clipboard to {host}?",
                        host = host
                    ),
                    (What::Reading, _) => tr!("Upload to {host}?", host = host),
                }
            }
            Step::Running => {
                let ids: Vec<u64> = u.uploads.waiting().collect();
                let (mut done, mut total, mut names, mut paused) = (0u64, 0u64, Vec::new(), false);
                if let Some(fc) = &u.fc {
                    let t = &fc.read(cx).transfers;
                    paused = t.paused;
                    for t in t.active.iter().filter(|t| ids.contains(&t.id)) {
                        done += t.done;
                        total += t.total;
                        names.push(t.name.clone());
                    }
                }
                if let Some(first) = names.first() {
                    lines.push((first.clone(), color::TEXT));
                }
                lines.push((
                    if paused {
                        tr!("Transfers are paused in Files.").into()
                    } else {
                        tr!("{done} of {size}", done = human(done), size = human(total))
                    },
                    color::TEXT_SECONDARY,
                ));
                if prod {
                    lines.push((format!("PROD {host}"), color::PROD_TEXT));
                }
                if total > 0 {
                    progress = Some((done as f32 / total as f32).clamp(0.0, 1.0));
                }
                buttons.push(
                    button(
                        "pu-stop",
                        tr!(button, ctx = "paste upload", "Cancel"),
                        false,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.upload_cancel(cx))),
                );
                tr!("Uploading to {host}", host = host)
            }
            Step::Offer(text, why) => {
                path = Some(text.clone());
                lines.push((why_not_typed(*why).into(), color::TEXT_SECONDARY));
                let text = text.clone();
                buttons.push(
                    button("pu-copy", tr!("Copy path"), true)
                        .debug_selector(|| "pu-copy".into())
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            v.close_upload(cx);
                        })),
                );
                buttons.push(close(cx));
                match u.local {
                    true => tr!("The path of the file").into(),
                    false => tr!("Uploaded to {host}", host = host),
                }
            }
        };
        if let Some(n) = &u.note {
            lines.push((n.clone(), color::ERROR));
        }
        let thumb = match &u.what {
            What::Picture(s) if matches!(u.step, Step::Asking) => s.thumb.clone(),
            _ => None,
        };
        Some(
            div()
                .absolute()
                .top(px(12.0))
                .left(px(12.0))
                .right(px(12.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("paste-upload-card")
                        // Over the grid: its clicks never reach the terminal or the program underneath.
                        .occlude()
                        .debug_selector(|| "paste-upload-card".into())
                        .when(field.is_some(), |d| {
                            d.on_key_down(cx.listener(Self::upload_field_key))
                        })
                        .max_w(px(560.0))
                        .min_w_0()
                        .p_3()
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(if prod { color::PROD } else { color::BORDER }))
                        .rounded(px(size::R_SM))
                        .shadow(crate::theme::elevation(2))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(color::TEXT))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when(prod, |d| d.child(crate::workspace::env_plate("prod", true)))
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(title)),
                        )
                        .when_some(thumb, |d, image| {
                            let s = image.size(0);
                            d.child(
                                img(image).max_w_full().w(px(s.width.0 as f32 / 2.0)).h(px(s
                                    .height
                                    .0
                                    as f32
                                    / 2.0)),
                            )
                        })
                        .when_some(field, |d, field| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(size::UI_SECONDARY))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(c(color::TEXT_SECONDARY))
                                            .child(tr!("Folder")),
                                    )
                                    .child(match field {
                                        Some(f) => div()
                                            .flex_1()
                                            .min_w(px(200.0))
                                            .child(f)
                                            .into_any_element(),
                                        None => div()
                                            .text_color(c(color::TEXT_SECONDARY))
                                            .child(tr!("asking the host…"))
                                            .into_any_element(),
                                    }),
                            )
                        })
                        .when_some(path, |d, p| {
                            d.child(
                                div()
                                    .font_family(crate::theme::MONO_FONT)
                                    .text_color(c(color::TEXT))
                                    .child(p),
                            )
                        })
                        .children(lines.into_iter().map(|(t, col)| {
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(col))
                                .child(t)
                        }))
                        .when_some(progress, |d, f| {
                            d.child(
                                div()
                                    .h(px(4.0))
                                    .w_full()
                                    .rounded(px(2.0))
                                    .bg(c(color::BORDER))
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded(px(2.0))
                                            .bg(c(color::ACCENT))
                                            .w(gpui::relative(f)),
                                    ),
                            )
                        })
                        .child(div().pt_1().flex().gap_2().children(buttons))
                        .when_some(hint, |d, h| {
                            d.child(
                                div()
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .text_size(px(size::UI_SECONDARY))
                                    .child(h),
                            )
                        }),
                ),
        )
    }
}

#[cfg(test)]
#[path = "paste_upload_tests.rs"]
mod tests;
