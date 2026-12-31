//! A text file in a tab, to change it or to look at it (EDIT-001): one on a server, or one on this computer.
//!
//! The text itself is `crates/editor`, and it is in memory only: nothing of it is written to this computer's disk but a
//! local file that is saved. A file on a server is read and saved through the engine's checked replace (SFTP-006): a
//! temporary file beside it, compared, then renamed; when the server's file isn't the one that was read, it asks. The tab
//! belongs to one host and one path, always on its strip. Whatever fails, the text stays, and closing or quitting asks
//! first (`edit_guard`). A file too big to edit is shown a part at a time, read-only.

use crate::assets::icon;
use crate::edit_copy::{EditAsk, Origin};
use crate::file_conn::{Conn, ConnEvent, FileConn, TabEdit};
use crate::file_list::{display_name, human_size};
use crate::files_panel::{edit_question_lines, tip};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::{env_plate, focusable_flat};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, KeyBinding, KeyDownEvent,
    ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    ScrollStrategy, ShapedLine, TextRun, UTF16Selection, UnderlineStyle, UniformListScrollHandle,
    Window, canvas, div, fill, point, prelude::*, px, uniform_list,
};
use myxterm_editor::{
    Buffer, Cannot, Colours, Encoding, Ink, Language, Part, Pos, Query, Refused, Sel, Shown, Span,
    TextId, Which,
};
use myxterm_files::{
    Contents, EditAnswer, EditBaseline, EditQuestionKind, EditRead, LocalBaseline, LocalRead,
    LocalSaved,
};
use myxterm_l10n::{tr, trn};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

const ROW_H: f32 = 19.0;
/// Free room beside the numbers, on both sides.
const PAD: f32 = 10.0;
const CONTEXT: &str = "TextEditor";
/// More places than this are counted as "more than".
const MANY: usize = 10_000;
/// The end of a file that grows meanwhile is looked for so many times.
const CATCH_UP: u8 = 3;

/// What a key does here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Do {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    WordLeft,
    WordRight,
    Home,
    End,
    Top,
    Bottom,
    Backspace,
    Delete,
    BackspaceWord,
    DeleteWord,
    DeleteToStart,
    Enter,
    Tab,
    Untab,
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    Save,
    Find,
    Next,
    Previous,
    Escape,
    /// To the buttons of the question above the text.
    Buttons,
}

/// The second: with the selection.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = text_editor, no_json)]
pub(crate) struct Key(Do, bool);

pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    use Do::*;
    let mut keys: Vec<(&str, Do, bool)> = vec![
        ("backspace", Backspace, false),
        ("shift-backspace", Backspace, false),
        ("delete", Delete, false),
        ("enter", Enter, false),
        ("shift-enter", Enter, false),
        ("tab", Tab, false),
        ("shift-tab", Untab, false),
        ("escape", Escape, false),
        ("f6", Buttons, false),
    ];
    let mut moves = |k: &[(&'static str, &'static str, Do)]| {
        for (plain, shifted, d) in k {
            keys.extend([(*plain, *d, false), (*shifted, *d, true)]);
        }
    };
    moves(&[
        ("left", "shift-left", Left),
        ("right", "shift-right", Right),
        ("up", "shift-up", Up),
        ("down", "shift-down", Down),
        ("home", "shift-home", Home),
        ("end", "shift-end", End),
        ("pageup", "shift-pageup", PageUp),
        ("pagedown", "shift-pagedown", PageDown),
    ]);
    if crate::platform::IS_MAC {
        moves(&[
            ("alt-left", "alt-shift-left", WordLeft),
            ("alt-right", "alt-shift-right", WordRight),
            ("cmd-left", "cmd-shift-left", Home),
            ("cmd-right", "cmd-shift-right", End),
            ("cmd-up", "cmd-shift-up", Top),
            ("cmd-down", "cmd-shift-down", Bottom),
        ]);
        keys.extend([
            ("alt-backspace", BackspaceWord, false),
            ("alt-delete", DeleteWord, false),
            ("cmd-backspace", DeleteToStart, false),
            ("cmd-a", SelectAll, false),
            ("cmd-c", Copy, false),
            ("cmd-x", Cut, false),
            ("cmd-v", Paste, false),
            ("cmd-z", Undo, false),
            ("cmd-shift-z", Redo, false),
            ("cmd-s", Save, false),
            ("cmd-f", Find, false),
            ("cmd-g", Next, false),
            ("cmd-shift-g", Previous, false),
        ]);
    } else {
        moves(&[
            ("ctrl-left", "ctrl-shift-left", WordLeft),
            ("ctrl-right", "ctrl-shift-right", WordRight),
            ("ctrl-home", "ctrl-shift-home", Top),
            ("ctrl-end", "ctrl-shift-end", Bottom),
        ]);
        keys.extend([
            ("ctrl-backspace", BackspaceWord, false),
            ("ctrl-delete", DeleteWord, false),
            ("ctrl-a", SelectAll, false),
            ("ctrl-c", Copy, false),
            ("ctrl-insert", Copy, false),
            ("ctrl-shift-c", Copy, false),
            ("ctrl-x", Cut, false),
            ("shift-delete", Cut, false),
            ("ctrl-v", Paste, false),
            ("shift-insert", Paste, false),
            ("ctrl-shift-v", Paste, false),
            ("ctrl-z", Undo, false),
            ("ctrl-shift-z", Redo, false),
            ("ctrl-y", Redo, false),
            ("ctrl-s", Save, false),
            ("ctrl-f", Find, false),
            ("ctrl-shift-f", Find, false),
            ("f3", Next, false),
            ("shift-f3", Previous, false),
        ]);
    }
    (keys.into_iter())
        .map(|(k, d, shift)| KeyBinding::new(k, Key(d, shift), Some(CONTEXT)))
        .collect()
}

impl Do {
    /// It would change the text.
    fn changes(self) -> bool {
        matches!(
            self,
            Do::Backspace
                | Do::Delete
                | Do::BackspaceWord
                | Do::DeleteWord
                | Do::DeleteToStart
                | Do::Enter
                | Do::Tab
                | Do::Untab
                | Do::Cut
                | Do::Paste
                | Do::Undo
                | Do::Redo
        )
    }
}

enum State {
    Loading,
    Failed(String),
    Open(Box<Buffer>),
}

/// Where the file is.
#[derive(Clone)]
pub(crate) enum Place {
    /// Kept while the tab is open, as Commander does: the SSH tab may go first.
    Remote(Entity<FileConn>),
    Local,
}

/// The last part of a path; Windows has two signs between them.
pub(crate) fn name_of(path: &str, local: bool) -> &str {
    let ends: &[char] = match local && cfg!(windows) {
        true => &['/', '\\'],
        false => &['/'],
    };
    path.rsplit(ends).next().unwrap_or(path)
}

/// The file as it was read or last saved: what a save compares with.
enum Base {
    Remote(Box<EditBaseline>, Origin),
    Local(LocalBaseline),
}

/// What the tab waits for.
enum Waits {
    /// A read over the connection, by its number there.
    Read(u64),
    /// A part, by the number of the read, and where that starts.
    Part(u64, Which, u64),
    /// A read on this computer.
    Disk(u64),
    /// A save of this text; over the connection: its number there.
    Save(TextId, Option<u64>),
}

/// Which part of a big file is on the screen.
struct Shows {
    from: u64,
    to: u64,
    size: u64,
}

/// "Find" goes on through the parts of a big file.
struct Seeks {
    back: bool,
}

/// What an input method is composing: shown at the cursor, not in the text yet.
struct Composing {
    text: String,
    /// The cursor in it, in bytes.
    at: usize,
}

struct FindBar {
    what: Entity<TextInput>,
    with: Entity<TextInput>,
    case: bool,
    found: usize,
    _subs: [gpui::Subscription; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Note {
    Said,
    Warning,
    Error,
}

pub(crate) enum TextEvent {
    /// The connection of this file has ended, and it should be saved: is there another one to the same server?
    WantsConnection,
}

impl EventEmitter<TextEvent> for EditorView {}

pub(crate) struct EditorView {
    place: Place,
    /// The path it was opened by.
    asked: String,
    /// The real file, once read.
    path: String,
    /// Only to look at: nothing changes the text.
    look: bool,
    state: State,
    base: Option<Base>,
    /// The environment it was read in.
    from: Option<String>,
    waits: Option<Waits>,
    /// Counts the reads on this computer.
    reads: u64,
    /// `None`: all of the file is here.
    part: Option<Shows>,
    /// What the parts are read as.
    encoding: Option<Encoding>,
    catch_up: u8,
    seeks: Option<Seeks>,
    colours: Option<Colours>,
    question: Option<EditAsk>,
    /// For a file on this computer: the question that "go on" was said to.
    approved: Option<EditQuestionKind>,
    /// How the last save was checked.
    saved: Option<String>,
    /// A save that needs a second press.
    armed: bool,
    /// The same for a question's dangerous button.
    answer_armed: bool,
    note: Option<(String, Note)>,
    /// A character was refused: offer UTF-8.
    offer_utf8: bool,
    /// The list of encodings is open.
    encodings: bool,
    composing: Option<Composing>,
    find: Option<FindBar>,
    /// The longest line, for the width of the list.
    widest: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    buttons: FocusHandle,
    dragging: bool,
    _subs: Vec<gpui::Subscription>,
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A text ready to be shown, made off the window's thread.
struct Made {
    buffer: Buffer,
    colours: Option<Colours>,
    widest: usize,
}

fn made(buffer: Buffer, name: &str) -> Made {
    let language = Language::of(name, buffer.line(0));
    let lines = (0..buffer.lines()).map(|l| buffer.line(l));
    Made {
        colours: language.map(|l| Colours::new(l, lines)),
        widest: widest(&buffer),
        buffer,
    }
}

/// What the engine says when it has read `data` from the file `path`.
#[cfg(test)]
pub(crate) fn read_for_test(path: &str, data: &[u8]) -> TabEdit {
    TabEdit::Read(EditRead::Whole {
        contents: Contents::new(data.to_vec()),
        baseline: Box::new(EditBaseline {
            path: path.into(),
            size: data.len() as u64,
            mtime: Some(1_700_000_000),
            sha256: Default::default(),
            uid: Some(1000),
            gid: Some(1000),
            permissions: Some(0o100_644),
        }),
        verified: myxterm_files::Verified::Sha256(String::new()),
    })
}

impl EditorView {
    /// `look`: only to look at it.
    pub(crate) fn new(
        place: Place,
        path: String,
        look: bool,
        cx: &mut Context<Self>,
    ) -> EditorView {
        let mut v = EditorView {
            place: Place::Local,
            asked: path.clone(),
            path,
            look,
            state: State::Loading,
            base: None,
            from: None,
            waits: None,
            reads: 0,
            part: None,
            encoding: None,
            catch_up: 0,
            seeks: None,
            colours: None,
            question: None,
            approved: None,
            saved: None,
            armed: false,
            answer_armed: false,
            note: None,
            offer_utf8: false,
            encodings: false,
            composing: None,
            find: None,
            widest: 0,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            buttons: cx.focus_handle(),
            dragging: false,
            _subs: vec![cx.on_release(|v, cx| v.stop(cx))],
        };
        v.set_place(place, cx);
        v.read(cx);
        v
    }

    fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        self._subs.truncate(1);
        if let Place::Remote(fc) = &place {
            self.from = fc.read(cx).environment.clone();
            self._subs.extend([
                cx.subscribe(fc, |v, _, ev: &ConnEvent, cx| v.on_conn(ev, cx)),
                cx.observe(fc, |v, _, cx| v.looked(cx)),
            ]);
        }
        self.place = place;
    }

    fn name(&self) -> &str {
        name_of(&self.asked, matches!(self.place, Place::Local))
    }

    pub(crate) fn title(&self) -> String {
        let name = display_name(self.name());
        match self.unsaved() {
            true => format!("\u{2022} {name}"),
            false => name.into_owned(),
        }
    }

    pub(crate) fn environment(&self, cx: &App) -> Option<String> {
        self.connection()
            .and_then(|c| c.read(cx).environment.clone())
    }

    pub(crate) fn connection(&self) -> Option<&Entity<FileConn>> {
        match &self.place {
            Place::Remote(fc) => Some(fc),
            Place::Local => None,
        }
    }

    pub(crate) fn is_prod(&self, cx: &App) -> bool {
        self.connection().is_some_and(|c| c.read(cx).is_prod())
    }

    /// The host by its name, or this computer.
    fn host(&self, cx: &App) -> String {
        self.connection().map_or_else(
            || crate::commander::this_computer().to_owned(),
            |c| c.read(cx).label.clone(),
        )
    }

    /// The file and where it is, for the question before a close.
    pub(crate) fn named(&self, cx: &App) -> String {
        tr!(
            "{name}: {path} on {host}",
            name = display_name(self.name()),
            path = display_name(&self.path),
            host = self.host(cx)
        )
    }

    /// The tab has this file, or tries to.
    pub(crate) fn is_for(&self, place: &Place, path: &str) -> bool {
        let same = match (&self.place, place) {
            (Place::Remote(a), Place::Remote(b)) => a == b,
            (Place::Local, Place::Local) => true,
            _ => false,
        };
        same && (self.asked == path || self.path == path)
    }

    /// Something typed is only here.
    pub(crate) fn unsaved(&self) -> bool {
        matches!(&self.state, State::Open(b) if b.dirty() && self.part.is_none())
    }

    /// What a close would lose, with what an input method still composes.
    pub(crate) fn unsaved_text(&mut self, cx: &mut Context<Self>) -> Option<TextId> {
        self.commit(cx);
        self.unsaved().then(|| self.buffer().map(Buffer::state))?
    }

    /// It is asked for to be edited, and was open to look at it.
    pub(crate) fn allow_edit(&mut self, cx: &mut Context<Self>) {
        self.look = false;
        cx.notify();
    }

    /// `fc` can take over from the connection that ended.
    pub(crate) fn goes_to(&self, fc: &FileConn) -> bool {
        match (&self.base, &self.place) {
            (Some(Base::Remote(_, origin)), Place::Remote(_)) => {
                fc.takes_over(origin, self.from.as_deref())
            }
            _ => false,
        }
    }

    fn buffer(&self) -> Option<&Buffer> {
        match &self.state {
            State::Open(b) => Some(b),
            _ => None,
        }
    }

    /// Nothing changes the text: it is only to be looked at, or a part of a bigger one.
    fn read_only(&self) -> bool {
        self.look || self.part.is_some()
    }

    fn saving(&self) -> bool {
        matches!(self.waits, Some(Waits::Save(..)))
    }

    fn failed(&mut self, why: String, cx: &mut Context<Self>) {
        self.waits = None;
        self.state = State::Failed(why);
        cx.notify();
    }

    fn say(&mut self, text: String, note: Note) {
        self.note = Some((text, note));
    }

    /// Nobody waits any more for what is under way.
    fn stop(&mut self, cx: &mut App) {
        let Some(fc) = self.connection().cloned() else {
            return;
        };
        match self.waits.take() {
            Some(Waits::Read(id) | Waits::Save(_, Some(id))) => {
                fc.update(cx, |c, _| c.tab_stop(id));
            }
            Some(Waits::Part(n, ..)) => fc.read(cx).forget_preview(n),
            _ => {}
        }
    }

    // Reading.

    /// The whole file, from the start.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.state = State::Loading;
        self.part = None;
        match self.place.clone() {
            Place::Remote(fc) => {
                let path = self.asked.clone();
                match fc.update(cx, |c, _| c.tab_read(path)) {
                    Ok(id) => self.waits = Some(Waits::Read(id)),
                    Err(why) => self.failed(why, cx),
                }
            }
            Place::Local => {
                self.reads += 1;
                let (n, path) = (self.reads, PathBuf::from(&self.asked));
                self.waits = Some(Waits::Disk(n));
                let work = cx.background_spawn(async move { myxterm_files::read_local(&path) });
                cx.spawn(async move |v, cx| {
                    let read = work.await;
                    let _ = v.update(cx, |v, cx| {
                        if !matches!(v.waits, Some(Waits::Disk(w)) if w == n) {
                            return;
                        }
                        v.waits = None;
                        match read {
                            Ok(LocalRead::Whole { contents, baseline }) => {
                                v.path = shown_path(&baseline.path);
                                v.arrived(contents, Base::Local(baseline), cx);
                            }
                            Ok(LocalRead::TooLarge { size }) => v.too_big(size, cx),
                            Err(why) => v.failed(why, cx),
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn on_conn(&mut self, ev: &ConnEvent, cx: &mut Context<Self>) {
        match ev {
            ConnEvent::TabEdit { id, what } => {
                let mine = match self.waits {
                    Some(Waits::Read(w) | Waits::Save(_, Some(w))) => w == *id,
                    _ => false,
                };
                if mine {
                    self.told(what.clone(), cx);
                }
            }
            ConnEvent::Preview { generation, result } => {
                let (which, from) = match self.waits {
                    Some(Waits::Part(n, which, from)) if n == *generation => (which, from),
                    _ => return,
                };
                match result {
                    Ok(p) => {
                        let size = p.size.unwrap_or(0).max(from + p.data.len() as u64);
                        self.path.clone_from(&p.path);
                        self.part_arrived(which, from, Arc::new(p.data.clone()), size, cx);
                    }
                    Err(why) => self.part_failed(why.clone(), cx),
                }
            }
            _ => {}
        }
    }

    /// Something about the connection changed: what isn't under way there any more was lost with it.
    fn looked(&mut self, cx: &mut Context<Self>) {
        let Some(fc) = self.connection().cloned() else {
            return;
        };
        let c = fc.read(cx);
        match &self.waits {
            Some(Waits::Read(id)) if !c.tab_waits(*id) => {
                self.failed(
                    tr!("The connection ended before the file was read.").into(),
                    cx,
                );
            }
            Some(Waits::Save(_, Some(id))) if !c.tab_waits(*id) => {
                self.waits = None;
                self.question = None;
                self.say(
                    tr!("The connection ended during the save: the server has the old text or yours. Yours is still here; reconnect and save again.").into(),
                    Note::Error,
                );
            }
            Some(Waits::Part(..)) if c.conn != Conn::Ready => {
                self.part_failed(tr!("Files isn't connected").into(), cx);
            }
            _ => {}
        }
        cx.notify();
    }

    fn told(&mut self, what: TabEdit, cx: &mut Context<Self>) {
        match what {
            TabEdit::Read(EditRead::Whole {
                contents, baseline, ..
            }) => {
                self.waits = None;
                let Some(fc) = self.connection() else { return };
                let origin = fc.read(cx).origin();
                self.path.clone_from(&baseline.path);
                self.arrived(contents, Base::Remote(baseline, origin), cx);
            }
            TabEdit::Read(EditRead::TooLarge { path, size }) => {
                self.waits = None;
                self.path = path;
                self.too_big(size, cx);
            }
            TabEdit::Saved(baseline, check) => {
                if let Some(Base::Remote(b, _)) = &mut self.base {
                    *b = baseline;
                }
                self.is_saved(check, cx);
            }
            TabEdit::Asks(ask) => {
                self.answer_armed = false;
                self.question = Some(ask);
            }
            TabEdit::Kept => {
                self.waits = None;
                self.question = None;
            }
            TabEdit::Failed(why) => {
                let read = matches!(self.waits, Some(Waits::Read(_)));
                self.waits = None;
                self.question = None;
                match read {
                    true => self.failed(why, cx),
                    false => self.not_saved(&why),
                }
            }
        }
        cx.notify();
    }

    /// All bytes are here: taking them apart must not hold up the window.
    fn arrived(&mut self, contents: Contents, base: Base, cx: &mut Context<Self>) {
        self.reads += 1;
        let n = self.reads;
        self.waits = Some(Waits::Disk(n));
        let name = self.name().to_owned();
        let size = contents.bytes().len() as u64;
        let work =
            cx.background_spawn(
                async move { Buffer::open(contents.bytes()).map(|b| made(b, &name)) },
            );
        cx.spawn(async move |v, cx| {
            let text = work.await;
            let _ = v.update(cx, |v, cx| {
                if !matches!(v.waits, Some(Waits::Disk(w)) if w == n) {
                    return;
                }
                v.waits = None;
                match text {
                    Ok(m) => {
                        v.base = Some(base);
                        v.show(m);
                    }
                    Err(Refused::TooLarge) => v.too_big(size, cx),
                    Err(Refused::LongLine(line)) => {
                        v.too_big(size, cx);
                        v.say(
                            tr!(
                                "Read-only: line {line} is too long to edit here.",
                                line = line
                            ),
                            Note::Said,
                        );
                    }
                    Err(Refused::NotText | Refused::NotInEncoding) => v.failed(
                        tr!("This isn't a text file. Download it to open it.").into(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show(&mut self, m: Made) {
        self.widest = m.widest;
        self.colours = m.colours;
        self.state = State::Open(Box::new(m.buffer));
    }

    // Parts of a file that is too big to edit.

    fn too_big(&mut self, size: u64, cx: &mut Context<Self>) {
        self.encoding = None;
        self.part = Some(Shows {
            from: 0,
            to: 0,
            size,
        });
        self.go_to_part(Which::From(0), cx);
    }

    fn go_to_part(&mut self, which: Which, cx: &mut Context<Self>) {
        let Some(size) = self.part.as_ref().map(|p| p.size) else {
            return;
        };
        self.stop(cx);
        let encoding = self.encoding.unwrap_or(Encoding::Utf8);
        let (from, len) = myxterm_editor::ask(which, size, encoding);
        match self.place.clone() {
            Place::Remote(fc) => {
                let n = crate::preview_view::next_generation();
                let path = self.path.clone();
                self.waits = Some(Waits::Part(n, which, from));
                if !fc.read(cx).preview_part(path, from, len, n) {
                    self.part_failed(tr!("Files isn't connected").into(), cx);
                }
            }
            Place::Local => {
                self.reads += 1;
                let (n, path) = (self.reads, PathBuf::from(&self.asked));
                self.waits = Some(Waits::Disk(n));
                let work =
                    cx.background_spawn(
                        async move { myxterm_files::read_local_part(&path, from, len) },
                    );
                cx.spawn(async move |v, cx| {
                    let read = work.await;
                    let _ = v.update(cx, |v, cx| {
                        if !matches!(v.waits, Some(Waits::Disk(w)) if w == n) {
                            return;
                        }
                        match read {
                            Ok((data, size)) => {
                                v.part_arrived(which, from, Arc::new(data), size, cx);
                            }
                            Err(why) => v.part_failed(why, cx),
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn part_failed(&mut self, why: String, cx: &mut Context<Self>) {
        self.waits = None;
        self.seeks = None;
        match self.state {
            // What was read stays on the screen.
            State::Open(_) => self.say(why, Note::Error),
            _ => self.failed(why, cx),
        }
        cx.notify();
    }

    fn part_arrived(
        &mut self,
        which: Which,
        from: u64,
        data: Arc<Vec<u8>>,
        size: u64,
        cx: &mut Context<Self>,
    ) {
        self.reads += 1;
        let n = self.reads;
        self.waits = Some(Waits::Disk(n));
        let known = self.encoding;
        let work = cx.background_spawn(async move {
            let encoding = match known {
                Some(e) => e,
                None => myxterm_editor::encoding_of(&data, data.len() as u64 >= size)?,
            };
            let part = Part::new(which, from, &data, size, encoding);
            let widest = widest(&part.text);
            Ok::<_, Refused>((part, encoding, widest))
        });
        cx.spawn(async move |v, cx| {
            let made = work.await;
            let _ = v.update(cx, |v, cx| {
                if !matches!(v.waits, Some(Waits::Disk(w)) if w == n) {
                    return;
                }
                v.waits = None;
                match made {
                    Ok((part, encoding, widest)) => {
                        v.encoding = Some(encoding);
                        v.show_part(which, part, widest, cx);
                    }
                    Err(_) => v.failed(
                        tr!("This isn't a text file. Download it to open it.").into(),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_part(&mut self, which: Which, part: Part, widest: usize, cx: &mut Context<Self>) {
        let (first, last) = (part.is_first(), part.is_last());
        self.part = Some(Shows {
            from: part.from,
            to: part.to,
            size: part.size,
        });
        self.widest = widest;
        self.colours = None;
        self.state = State::Open(Box::new(part.text));
        // The file grew since its end was looked for.
        if which == Which::Near(u64::MAX) && !last && self.catch_up < CATCH_UP {
            self.catch_up += 1;
            return self.go_to_part(which, cx);
        }
        self.catch_up = 0;
        let to_end = matches!(which, Which::Before(_)) || which == Which::Near(u64::MAX);
        if let State::Open(b) = &mut self.state
            && to_end
        {
            b.go_to(Pos::new(usize::MAX, usize::MAX), false);
        }
        self.count_found(cx);
        if let Some(s) = self.seeks.take() {
            let hit = self.query(cx).and_then(|q| {
                let b = self.buffer()?;
                match s.back {
                    true => b.find_back(&q, Pos::new(usize::MAX, usize::MAX)),
                    false => b.find(&q, Pos::default()),
                }
            });
            match hit {
                Some(hit) => {
                    if let State::Open(b) = &mut self.state {
                        pick(b, hit);
                    }
                }
                None if s.back && !first || !s.back && !last => {
                    self.seeks = Some(s);
                    let next = self.beside(self.seeks.as_ref().is_some_and(|s| s.back));
                    return self.go_to_part(next, cx);
                }
                None => self.say(tr!(ctx = "text editor", "Not found").into(), Note::Said),
            }
        }
        if let Some(line) = self.buffer().map(|b| b.sel.head.line) {
            let how = if line == 0 {
                ScrollStrategy::Top
            } else {
                ScrollStrategy::Center
            };
            self.scroll.scroll_to_item(line, how);
        }
    }

    /// The part before or after the one on the screen.
    fn beside(&self, back: bool) -> Which {
        match &self.part {
            Some(p) if back => Which::Before(p.from),
            Some(p) => Which::From(p.to),
            None => Which::From(0),
        }
    }

    /// Reads the text as `encoding` from now on.
    fn read_as(&mut self, encoding: Encoding, window: &mut Window, cx: &mut Context<Self>) {
        self.encodings = false;
        window.focus(&self.focus, cx);
        if let Some(from) = self.part.as_ref().map(|p| p.from) {
            self.encoding = Some(encoding);
            return self.go_to_part(Which::From(from), cx);
        }
        let name = self.name().to_owned();
        let State::Open(b) = &self.state else { return };
        if b.dirty() || self.saving() {
            self.say(
                tr!(
                    "Save or undo your changes first: the file is read again in the other encoding."
                )
                .into(),
                Note::Warning,
            );
        } else {
            match Buffer::open_as(&b.bytes(), encoding) {
                Ok(new) => {
                    self.note = None;
                    self.show(made(new, &name));
                }
                Err(_) => self.say(
                    tr!(
                        "This file can't be read as {encoding}.",
                        encoding = encoding.name()
                    ),
                    Note::Warning,
                ),
            }
        }
        self.count_found(cx);
        cx.notify();
    }

    /// "Edit" on a text that was opened to look at it.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.allow_edit(cx);
    }

    // Saving.

    fn is_saved(&mut self, check: String, cx: &mut Context<Self>) {
        self.question = None;
        self.approved = None;
        if let Some(Waits::Save(text, _)) = self.waits.take()
            && let State::Open(b) = &mut self.state
        {
            b.saved(text);
        }
        self.saved = Some(check);
        cx.notify();
    }

    fn not_saved(&mut self, why: &str) {
        self.say(
            tr!(
                "Not saved: {why}. Your text is still here.",
                why = why.trim_end_matches('.')
            ),
            Note::Error,
        );
    }

    /// ⌘S. On PROD, and when the file would become empty, it takes a second press.
    fn save(&mut self, cx: &mut Context<Self>) {
        self.commit(cx);
        let Some(b) = self.buffer() else { return };
        if self.read_only() {
            return self.say(tr!("Read-only.").into(), Note::Said);
        }
        if self.saving() {
            return;
        }
        let empty = b.lines() == 1 && b.line(0).is_empty();
        if !b.dirty() {
            self.armed = false;
            return self.say(
                tr!("Nothing to save: the file has this text.").into(),
                Note::Said,
            );
        }
        if (self.is_prod(cx) || empty) && !self.armed {
            self.armed = true;
            return;
        }
        self.armed = false;
        self.note = None;
        let ended = (self.connection()).is_some_and(|c| c.read(cx).conn != Conn::Ready);
        if ended {
            // There is one at once, or not at all: then the save says why it can't.
            cx.emit(TextEvent::WantsConnection);
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = view.update(cx, |v, cx| v.write(cx));
            });
            return;
        }
        self.write(cx);
    }

    /// Another connection to the server of this file.
    pub(crate) fn moved_to(&mut self, fc: Entity<FileConn>, cx: &mut Context<Self>) {
        self.stop(cx);
        self.set_place(Place::Remote(fc), cx);
        cx.notify();
    }

    fn write(&mut self, cx: &mut Context<Self>) {
        let State::Open(b) = &mut self.state else {
            return;
        };
        // Undo stops at what was saved.
        b.seal();
        let (text, contents) = (b.state(), Contents::new(b.bytes()));
        match (&self.base, self.place.clone()) {
            (Some(Base::Remote(base, origin)), Place::Remote(fc)) => {
                match fc.update(cx, |c, _| c.tab_save(contents, base, origin)) {
                    Ok(id) => self.waits = Some(Waits::Save(text, Some(id))),
                    Err(why) => self.not_saved(&why),
                }
            }
            (Some(Base::Local(base)), Place::Local) => {
                self.waits = Some(Waits::Save(text, None));
                let (base, approved) = (base.clone(), self.approved.take());
                let work = cx.background_spawn(async move {
                    myxterm_files::save_local(&contents, &base, approved.as_ref())
                });
                cx.spawn(async move |v, cx| {
                    let done = work.await;
                    let _ = v.update(cx, |v, cx| v.written(done, cx));
                })
                .detach();
            }
            _ => {}
        }
        cx.notify();
    }

    fn written(&mut self, done: Result<LocalSaved, String>, cx: &mut Context<Self>) {
        match done {
            Ok(LocalSaved::Done(base)) => {
                self.base = Some(Base::Local(base));
                self.is_saved(tr!("read back").into(), cx);
            }
            Ok(LocalSaved::Asks(kind)) => {
                self.waits = None;
                self.answer_armed = false;
                self.question = Some(EditAsk {
                    id: 0,
                    kind,
                    path: self.path.clone(),
                    detail: String::new(),
                });
            }
            Err(why) => {
                self.waits = None;
                self.not_saved(&why);
            }
        }
        cx.notify();
    }

    fn answer(&mut self, answer: EditAnswer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = &self.question else { return };
        if answer == EditAnswer::Proceed && self.is_prod(cx) && !self.answer_armed {
            self.answer_armed = true;
            return cx.notify();
        }
        self.answer_armed = false;
        let (id, kind) = (ask.id, ask.kind.clone());
        self.question = None;
        match self.place.clone() {
            Place::Remote(fc) => fc.update(cx, |c, _| c.tab_answer(id, answer)),
            Place::Local if answer == EditAnswer::Proceed => {
                self.approved = Some(kind);
                self.write(cx);
            }
            Place::Local => {}
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // Changing.

    /// Something was done to the text: `done` says whether it could be.
    fn changed(&mut self, done: Result<(), Cannot>, window: &mut Window, cx: &mut Context<Self>) {
        self.armed = false;
        self.offer_utf8 = false;
        self.note = None;
        if let State::Open(b) = &mut self.state
            && let Some(now) = b.take_changed()
            && let Some(colours) = &mut self.colours
        {
            colours.changed(now, |l| b.line(l), b.lines());
        }
        match done {
            Ok(()) => {}
            Err(Cannot::File) => self.say(
                tr!(
                    "Not put in: a file here can have at most {mib} MiB and {n} lines.",
                    mib = myxterm_editor::MAX_BYTES >> 20,
                    n = myxterm_editor::MAX_LINES
                ),
                Note::Warning,
            ),
            Err(Cannot::Line) => self.say(
                tr!(
                    "Not changed: a line here can have at most {n} bytes.",
                    n = myxterm_editor::MAX_LINE
                ),
                Note::Warning,
            ),
            Err(Cannot::Encoding(what)) => {
                self.offer_utf8 = true;
                let encoding = self.buffer().map_or("", |b| b.encoding().name());
                self.say(
                    tr!(
                        "Not put in: this file is in {encoding}, which has no \u{201c}{what}\u{201d}.",
                        encoding = encoding,
                        what = what
                    ),
                    Note::Warning,
                );
            }
        }
        if let State::Open(b) = &self.state {
            let long = |l: usize| b.line(l).len();
            if self.widest >= b.lines() {
                self.widest = widest(b);
            } else if long(b.sel.head.line) > long(self.widest) {
                self.widest = b.sel.head.line;
            }
        }
        self.count_found(cx);
        self.show_cursor(window, cx);
    }

    /// What is being composed goes into the text as it stands.
    fn commit(&mut self, cx: &mut Context<Self>) {
        if let Some(made) = self.composing.take()
            && let State::Open(b) = &mut self.state
        {
            let _ = b.type_text(&made.text);
            if let (Some(now), Some(colours)) = (b.take_changed(), &mut self.colours) {
                colours.changed(now, |l| b.line(l), b.lines());
            }
            cx.notify();
        }
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only() {
            return;
        }
        let text = cx.read_from_clipboard().and_then(|i| i.text());
        let (Some(text), State::Open(b)) = (text, &mut self.state) else {
            return;
        };
        let done = b.insert(&text);
        self.changed(done, window, cx);
    }

    fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        match self.buffer() {
            Some(b) if !b.sel.is_empty() => {
                cx.write_to_clipboard(ClipboardItem::new_string(b.selected()));
                true
            }
            _ => false,
        }
    }

    fn act(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let Key(what, more) = *key;
        self.commit(cx);
        let page = self.page();
        if self.read_only() && what.changes() {
            return;
        }
        // At the ends of a part the next one follows.
        if self.part.is_some() && self.turn(what, cx) {
            return;
        }
        let State::Open(b) = &mut self.state else {
            return;
        };
        let mut done = Ok(());
        let at = b.sel.head;
        // An arrow without Shift goes to the edge of what is selected.
        let edge = |b: &Buffer, p: Pos| {
            if more || b.sel.is_empty() {
                None
            } else {
                Some(p)
            }
        };
        match what {
            Do::Left => b.go_to(edge(b, b.sel.start()).unwrap_or_else(|| b.left(at)), more),
            Do::Right => b.go_to(edge(b, b.sel.end()).unwrap_or_else(|| b.right(at)), more),
            Do::Up => b.go_lines(-1, more),
            Do::Down => b.go_lines(1, more),
            Do::PageUp => b.go_lines(-page, more),
            Do::PageDown => b.go_lines(page, more),
            Do::WordLeft => b.go_to(b.word_left(at), more),
            Do::WordRight => b.go_to(b.word_right(at), more),
            Do::Home => b.go_to(b.home(at), more),
            Do::End => b.go_to(b.end(at), more),
            Do::Top => b.go_to(Pos::default(), more),
            Do::Bottom => b.go_to(Pos::new(usize::MAX, usize::MAX), more),
            Do::SelectAll => {
                b.select_all();
                // The view stays where it is.
                return cx.notify();
            }
            Do::Copy => {
                self.copy(cx);
                return;
            }
            Do::Save => {
                self.save(cx);
                return cx.notify();
            }
            Do::Find => return self.open_find(window, cx),
            Do::Next => return self.find_next(false, window, cx),
            Do::Previous => return self.find_next(true, window, cx),
            Do::Buttons => return window.focus(&self.buttons, cx),
            Do::Escape => return self.escape(window, cx),
            Do::Backspace => b.backspace(),
            Do::Delete => b.delete(),
            Do::BackspaceWord => b.backspace_word(),
            Do::DeleteWord => b.delete_word(),
            Do::DeleteToStart => b.delete_to_line_start(),
            Do::Enter => done = b.new_line(),
            Do::Tab => done = b.tab(),
            Do::Untab => done = b.untab(),
            Do::Undo => {
                b.undo();
            }
            Do::Redo => {
                b.redo();
            }
            Do::Paste => return self.paste(window, cx),
            Do::Cut => {
                if !self.copy(cx) {
                    return;
                }
                if let State::Open(b) = &mut self.state {
                    b.delete();
                }
            }
        }
        match what {
            Do::Left | Do::Right | Do::Up | Do::Down | Do::PageUp | Do::PageDown => {
                self.show_cursor(window, cx)
            }
            Do::WordLeft | Do::WordRight | Do::Home | Do::End | Do::Top | Do::Bottom => {
                self.show_cursor(window, cx)
            }
            _ => self.changed(done, window, cx),
        }
    }

    /// The nearest thing that is open: the question (nothing is written), the second press, what is said, the search.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.question.is_some() {
            return self.answer(EditAnswer::Keep, window, cx);
        }
        if self.seeks.take().is_some() || std::mem::take(&mut self.encodings) {
            window.focus(&self.focus, cx);
            return cx.notify();
        }
        if std::mem::take(&mut self.armed) || self.note.take().is_some() {
            self.offer_utf8 = false;
        } else {
            self.find = None;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // Finding.

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = (self.buffer())
            .map(|b| b.selected())
            .filter(|s| !s.is_empty() && s.len() <= 200 && !s.contains('\n'));
        if self.buffer().is_none() {
            return;
        }
        if self.find.is_none() {
            let field = |says: &'static str, cx: &mut Context<Self>| {
                cx.new(|cx| TextInput::new(says, "", cx).accessible(says, ""))
            };
            let what = field(tr!("Find in this file"), cx);
            let with = field(tr!("Replace with"), cx);
            let subs = [
                cx.subscribe(&what, |v, _, _: &InputEvent, cx| v.sought(cx)),
                cx.subscribe(&with, |_, _, _: &InputEvent, cx| cx.notify()),
            ];
            self.find = Some(FindBar {
                what,
                with,
                case: false,
                found: 0,
                _subs: subs,
            });
        }
        let Some(f) = &self.find else { return };
        let field = f.what.clone();
        if let Some(text) = picked {
            field.update(cx, |f, cx| f.set_text(&text, cx));
        }
        field.update(cx, |f, cx| f.select_whole(cx));
        window.focus(&field.focus_handle(cx), cx);
        self.count_found(cx);
        cx.notify();
    }

    fn query(&self, cx: &App) -> Option<Query> {
        let f = self.find.as_ref()?;
        Query::new(&f.what.read(cx).text(), f.case)
    }

    fn count_found(&mut self, cx: &App) {
        let q = self.query(cx);
        let n = match (&self.state, &q) {
            (State::Open(b), Some(q)) => b.count(q, MANY + 1),
            _ => 0,
        };
        if let Some(f) = &mut self.find {
            f.found = n;
        }
    }

    /// The text looked for changed: the first one from here on.
    fn sought(&mut self, cx: &mut Context<Self>) {
        self.count_found(cx);
        if let (Some(q), State::Open(b)) = (self.query(cx), &mut self.state)
            && let Some(hit) = b.find(&q, b.sel.start())
        {
            pick(b, hit);
            let line = hit.head.line;
            self.scroll.scroll_to_item(line, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn find_next(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            return self.open_find(window, cx);
        }
        let whole = self.part.is_none();
        let more =
            (self.part.as_ref()).is_some_and(|p| if back { p.from > 0 } else { p.to < p.size });
        if let (Some(q), State::Open(b)) = (self.query(cx), &mut self.state) {
            let hit = match back {
                true => b.find_back(&q, b.sel.start()),
                false => b.find(&q, b.sel.end()),
            };
            // In a part of a file it doesn't go round: the next part comes first.
            let hit = hit.filter(|h| {
                whole
                    || match back {
                        true => h.end() <= b.sel.start(),
                        false => h.start() >= b.sel.end(),
                    }
            });
            if hit.is_none() && more {
                self.seeks = Some(Seeks { back });
                let next = self.beside(back);
                return self.go_to_part(next, cx);
            }
            match hit {
                Some(hit) => {
                    pick(b, hit);
                    self.show_cursor(window, cx);
                }
                None => self.say(tr!(ctx = "text editor", "Not found").into(), Note::Said),
            }
        }
        cx.notify();
    }

    fn replace(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only() {
            return;
        }
        let (Some(q), Some(f)) = (self.query(cx), &self.find) else {
            return;
        };
        let with = f.with.read(cx).text();
        let State::Open(b) = &mut self.state else {
            return;
        };
        if all {
            let n = b.replace_all(&q, &with);
            self.changed(n.map(|_| ()), window, cx);
            if let Ok(n) = n {
                let text = trn!(
                    n = n,
                    one = "{n} place replaced",
                    other = "{n} places replaced"
                );
                self.say(text, Note::Said);
            }
            return;
        }
        // The first press shows it, the next replaces it.
        if b.is_hit(&q, b.sel) {
            let done = b.replace(b.sel.start(), b.sel.end(), &with);
            self.changed(done, window, cx);
        }
        self.find_next(false, window, cx);
    }

    fn find_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let in_with =
            (self.find.as_ref()).is_some_and(|f| f.with.focus_handle(cx).is_focused(window));
        match crate::files_panel::combo(&ev.keystroke).as_str() {
            "escape" => {
                self.find = None;
                window.focus(&self.focus, cx);
                cx.notify();
            }
            "enter" if in_with => self.replace(false, window, cx),
            "enter" => self.find_next(false, window, cx),
            "shift-enter" => self.find_next(true, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// A key past the edge of a part brings the one beside it. `true`: it did.
    fn turn(&mut self, what: Do, cx: &mut Context<Self>) -> bool {
        let (Some(p), Some(b)) = (&self.part, self.buffer()) else {
            return false;
        };
        let line = b.sel.head.line;
        let which = match what {
            Do::Top if p.from > 0 => Which::From(0),
            Do::Bottom if p.to < p.size => Which::Near(u64::MAX),
            Do::Down | Do::PageDown if line + 1 >= b.lines() && p.to < p.size => self.beside(false),
            Do::Up | Do::PageUp if line == 0 && p.from > 0 => self.beside(true),
            _ => return false,
        };
        self.go_to_part(which, cx);
        true
    }

    // Places on the screen.

    fn page(&self) -> isize {
        let h = self.scroll.0.borrow().base_handle.bounds().size.height;
        ((f32::from(h) / ROW_H) as isize - 1).max(1)
    }

    /// The width of the column with the numbers.
    fn gutter(&self, window: &Window) -> Pixels {
        if self.part.is_some() {
            return px(PAD * 2.0);
        }
        let digits = self.buffer().map_or(1, |b| b.lines().ilog10() as usize + 1);
        let zeros = shape("0".repeat(digits.max(3)), None, color::TEXT, window);
        zeros.width + px(PAD * 2.0)
    }

    /// Line `i` as it is drawn, with what is being composed in it.
    fn drawn(&self, i: usize) -> (Shown, Option<Range<usize>>) {
        let Some(b) = self.buffer() else {
            return (Shown::default(), None);
        };
        let shown = Shown::of(b.line(i));
        match &self.composing {
            Some(made) if i == b.sel.head.line => {
                let at = shown.from_line(b.sel.head.col);
                let mut shown = shown;
                shown.text.insert_str(at, &made.text);
                (shown, Some(at..at + made.text.len()))
            }
            _ => (shown, None),
        }
    }

    /// The cursor's place in the drawn text of its line.
    fn cursor(&self, shown: &Shown) -> usize {
        let Some(b) = self.buffer() else { return 0 };
        let at = shown.from_line(b.sel.head.col);
        at + self.composing.as_ref().map_or(0, |m| m.at)
    }

    /// The place under `at` in the window; beside the text: the nearest.
    fn pos_at(&self, at: Point<Pixels>, window: &Window) -> Option<Pos> {
        let b = self.buffer()?;
        let handle = self.scroll.0.borrow().base_handle.clone();
        let (bounds, offset) = (handle.bounds(), handle.offset());
        let y = f32::from(at.y - bounds.top() - offset.y).max(0.0);
        let line = ((y / ROW_H) as usize).min(b.lines() - 1);
        let x = at.x - bounds.left() - offset.x - self.gutter(window);
        let shown = Shown::of(b.line(line));
        let drawn = shape(shown.text.clone(), None, color::TEXT, window);
        Some(Pos::new(line, shown.to_line(drawn.closest_index_for_x(x))))
    }

    /// Scrolls no more than it takes to have the cursor on the screen.
    fn show_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(line) = self.buffer().map(|b| b.sel.head.line) {
            self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
            let (shown, _) = self.drawn(line);
            let drawn = shape(shown.text.clone(), None, color::TEXT, window);
            let x = drawn.x_for_index(self.cursor(&shown));
            let handle = self.scroll.0.borrow().base_handle.clone();
            let room = handle.bounds().size.width - self.gutter(window) - px(24.0);
            let mut at = handle.offset();
            if room > px(0.0) {
                at.x = at.x.clamp(-x, (room - x).min(px(0.0)).max(-x));
                handle.set_offset(at);
            }
        }
        cx.notify();
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.commit(cx);
        let Some(p) = self.pos_at(ev.position, window) else {
            return;
        };
        let State::Open(b) = &mut self.state else {
            return;
        };
        match ev.click_count {
            2 => b.select_word(p),
            3.. => b.select_line(p.line),
            _ => {
                b.go_to(p, ev.modifiers.shift);
                self.dragging = true;
            }
        }
        cx.notify();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        if let (Some(p), State::Open(b)) = (self.pos_at(ev.position, window), &mut self.state)
            && b.sel.head != p
        {
            b.go_to(p, true);
            self.show_cursor(window, cx);
        }
    }

    // Drawing.

    fn row(&mut self, i: usize, focused: bool, window: &Window) -> AnyElement {
        let spans = match (&mut self.colours, &self.state) {
            (Some(colours), State::Open(b)) if i < b.lines() => colours.of(i, |l| b.line(l)),
            _ => Vec::new(),
        };
        let Some(b) = self.buffer() else {
            return div().into_any_element();
        };
        let gutter = self.gutter(window);
        let (shown, composed) = self.drawn(i);
        let sel = b.sel;
        let here = i == sel.head.line;
        let picked =
            (!sel.is_empty() && (sel.start().line..=sel.end().line).contains(&i)).then(|| {
                let from = if i == sel.start().line {
                    sel.start().col
                } else {
                    0
                };
                let past = i < sel.end().line;
                let to = if past { b.line(i).len() } else { sel.end().col };
                (shown.from_line(from)..shown.from_line(to), past)
            });
        let cursor = (here && focused).then(|| self.cursor(&shown));
        let inks: Vec<(Range<usize>, u32)> = match composed {
            // Not while something is composed in the line.
            Some(_) => Vec::new(),
            None => (spans.into_iter())
                .map(|Span { at, ink }| {
                    (
                        shown.from_line(at.start)..shown.from_line(at.end),
                        ink_of(ink),
                    )
                })
                .collect(),
        };
        let line = shape_in(shown.text, composed, color::TEXT, &inks, window);
        let width = line.width + px(24.0);
        let offset = self.scroll.0.borrow().base_handle.offset().x;
        // In a part of a file nobody knows the number of a line.
        let numbered = self.part.is_none();
        let number = if here {
            color::TEXT
        } else {
            color::TEXT_TERTIARY
        };
        div()
            .id(("editor-row", i))
            .h(px(ROW_H))
            .min_w_full()
            .flex()
            .items_center()
            .when(here && focused && sel.is_empty(), |d| d.bg(c(color::HOVER)))
            .child(div().flex_none().w(gutter))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        let at = |i: usize| bounds.left() + line.x_for_index(i);
                        let quad = |x: Pixels, w: Pixels| {
                            Bounds::new(point(x, bounds.top()), gpui::size(w, bounds.size.height))
                        };
                        if let Some((r, past)) = &picked {
                            let end = at(r.end) + if *past { px(6.0) } else { px(0.0) };
                            let area = quad(at(r.start), end - at(r.start));
                            window.paint_quad(fill(area, c(color::SELECTED)));
                        }
                        let _ = line.paint(
                            bounds.origin,
                            bounds.size.height,
                            gpui::TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        if let Some(i) = cursor {
                            window.paint_quad(fill(quad(at(i), px(2.0)), c(color::ACCENT)));
                        }
                    },
                )
                .flex_none()
                .h_full()
                .w(width),
            )
            // Beside the text wherever that is scrolled to, over what goes under it.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(-offset)
                    .w(gutter - px(PAD / 2.0))
                    .h_full()
                    .pr(px(PAD / 2.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .bg(c(color::SURFACE))
                    .text_color(c(number))
                    .when(numbered, |d| d.child(format!("{}", i + 1))),
            )
            .into_any_element()
    }

    fn strip(&self, cx: &App) -> impl IntoElement {
        let environment = self.environment(cx);
        let host = self.host(cx);
        let local = self.connection().is_none();
        let (env, line) = match local {
            true => (None, Some(color::LOCAL)),
            false => crate::terminal_view::strip_spec_remote(environment.as_deref()),
        };
        let band = match line {
            Some(col) => div().h(px(2.0)).w_full().bg(c(col)).into_any_element(),
            None => crate::workspace::band(environment.as_deref(), false)
                .unwrap_or_else(|| div().into_any_element()),
        };
        let path = display_name(&self.path).into_owned();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(size::IDENTITY_STRIP))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(c(color::RAISED))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .when_some(env, |d, env| d.child(env_plate(&env, true)))
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(|| "editor-host".into())
                            .font_family(theme::MONO_FONT)
                            .text_color(c(color::TEXT))
                            .child(host),
                    )
                    .child(
                        div()
                            .id("editor-path")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::MONO_FONT)
                            .child(path.clone())
                            .tooltip(tip(path, &[])),
                    ),
            )
            .child(band)
    }

    /// What the text is and where the cursor stands, in words.
    fn about(&self, b: &Buffer) -> String {
        if let Some(p) = &self.part {
            return tr!(
                "{from}\u{2013}{to} of {size}",
                from = human_size(p.from),
                to = human_size(p.to),
                size = human_size(p.size)
            );
        }
        let at = b.sel.head;
        let column = b.line(at.line)[..at.col].chars().count() + 1;
        let n = b.lines();
        [
            tr!(
                "line {line}, column {column}",
                line = at.line + 1,
                column = column
            ),
            trn!(
                ctx = "text editor",
                n = n,
                one = "{n} line",
                other = "{n} lines"
            ),
            if b.crlf() { "CRLF" } else { "LF" }.into(),
        ]
        .join(" \u{b7} ")
    }

    fn bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let b = self.buffer()?;
        let encoding = self.encoding.unwrap_or(b.encoding()).name();
        let busy = self.waits.is_some();
        let (says, col) = if self.seeks.is_some() {
            (
                tr!("looking on\u{2026} (Esc stops)").to_string(),
                color::TEXT_SECONDARY,
            )
        } else if self.saving() && self.question.is_none() {
            (tr!("saving\u{2026}").to_string(), color::TEXT_SECONDARY)
        } else if busy && self.part.is_some() {
            (
                tr!("Reading the file\u{2026}").to_string(),
                color::TEXT_SECONDARY,
            )
        } else if self.part.is_some() {
            let says = tr!("read-only: too large to edit").to_string();
            (says, color::TEXT_SECONDARY)
        } else if self.look {
            (tr!("read-only").to_string(), color::TEXT_SECONDARY)
        } else if self.unsaved() {
            (tr!("not saved").to_string(), color::WARN)
        } else if let Some(check) = &self.saved {
            (
                tr!("saved \u{b7} {check}", check = check),
                color::TEXT_SECONDARY,
            )
        } else {
            (tr!("no changes").to_string(), color::TEXT_SECONDARY)
        };
        let parts = self.part.as_ref().map(|p| (p.from > 0, p.to < p.size));
        let step = |id: &'static str, glyph: &'static str, says: &'static str, on: bool| {
            focusable_flat(div().id(id))
                .debug_selector(move || id.into())
                .size(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .role(gpui::Role::Button)
                .aria_label(says)
                .tooltip(tip(says, &[]))
                .when(on, |d| d.cursor_pointer().hover(|d| d.bg(c(color::HOVER))))
                .child(icon(
                    glyph,
                    14.0,
                    if on {
                        color::TEXT_SECONDARY
                    } else {
                        color::BORDER
                    },
                ))
        };
        Some(
            div()
                .flex_none()
                .min_h(px(32.0))
                .px_2()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(120.0))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(self.about(b)),
                )
                .child(
                    div()
                        .debug_selector(|| "editor-says".into())
                        .flex_none()
                        .text_color(c(col))
                        .child(says),
                )
                .when_some(parts, |d, (before, after)| {
                    let turn = |which: fn(&EditorView) -> Which, on: bool| {
                        cx.listener(move |v: &mut EditorView, ev: &gpui::ClickEvent, w, cx| {
                            // The mouse leaves the keyboard with the text.
                            if !matches!(ev, gpui::ClickEvent::Keyboard(_)) {
                                w.focus(&v.focus, cx);
                            }
                            if on {
                                v.seeks = None;
                                let which = which(v);
                                v.go_to_part(which, cx);
                            }
                        })
                    };
                    d.child(
                        step("editor-first", "arrow-up", tr!("Start of the file"), before)
                            .on_click(turn(|_| Which::From(0), before)),
                    )
                    .child(
                        step("editor-before", "chevron-up", tr!("Part before"), before)
                            .on_click(turn(|v| v.beside(true), before)),
                    )
                    .child(
                        step("editor-after", "chevron-down", tr!("Next part"), after)
                            .on_click(turn(|v| v.beside(false), after)),
                    )
                    .child(
                        step("editor-last", "arrow-down", tr!("End of the file"), true)
                            .on_click(turn(|_| Which::Near(u64::MAX), true)),
                    )
                })
                .child(
                    flat("editor-encoding", encoding)
                        .tooltip(tip(tr!("Read the file in another encoding"), &[]))
                        .when(self.encodings, |d| d.bg(c(color::SELECTED)))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.encodings = !v.encodings;
                            cx.notify();
                        })),
                )
                .child(
                    flat("editor-find", tr!(ctx = "preview", "Find"))
                        .tooltip(tip(
                            tr!("Find and replace"),
                            crate::platform::keys(&["\u{2318}F"], &["Ctrl+F"]),
                        ))
                        .on_click(cx.listener(|v, _, w, cx| v.open_find(w, cx))),
                )
                .when(self.look && self.part.is_none() && self.base.is_some(), |d| {
                    d.child(
                        flat("editor-edit", tr!(button, ctx = "text editor", "Edit"))
                            .on_click(cx.listener(|v, _, w, cx| v.edit(w, cx))),
                    )
                })
                .when(!self.read_only(), |d| {
                    d.child(
                        flat("editor-save", tr!(button, ctx = "text editor", "Save"))
                            .when(self.unsaved(), |d| d.text_color(c(color::TEXT)))
                            .tooltip(tip(
                                tr!("Writes the file, unless somebody changed it meanwhile: then it asks"),
                                crate::platform::keys(&["\u{2318}S"], &["Ctrl+S"]),
                            ))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.save(cx);
                                cx.notify();
                            })),
                    )
                }),
        )
    }

    /// The encodings a file can be read in, while the list is open.
    fn encoding_list(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let now = self.encoding.or(self.buffer().map(Buffer::encoding))?;
        if !self.encodings {
            return None;
        }
        let all = [Encoding::Utf8, Encoding::Utf16Le]
            .into_iter()
            .chain(myxterm_editor::OLD.iter().map(|e| Encoding::Old(e)));
        let choices = all.enumerate().map(|(i, e)| {
            focusable_flat(div().id(("editor-read-as", i)))
                .debug_selector(move || format!("editor-read-as-{}", e.name()))
                .role(gpui::Role::Button)
                .px(px(8.0))
                .h(px(24.0))
                .flex()
                .items_center()
                .rounded(px(size::R_SM))
                .border_1()
                .border_color(c(color::BORDER))
                .cursor_pointer()
                .when(e == now, |d| d.bg(c(color::SELECTED)))
                .hover(|d| d.bg(c(color::HOVER)))
                .child(e.name())
                .on_click(cx.listener(move |v, _, w, cx| v.read_as(e, w, cx)))
        });
        Some(
            div()
                .debug_selector(|| "editor-encodings".into())
                .flex_none()
                .px_2()
                .py(px(6.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(
                    div()
                        .pr_1()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(tr!("Read as:")),
                )
                .children(choices),
        )
    }

    /// The question about a file that isn't the one that was opened.
    fn question_lines(&self, q: &EditAsk, host: &str) -> Vec<String> {
        let name = display_name(self.name());
        let path = display_name(&q.path);
        let size = match &self.base {
            Some(Base::Remote(b, _)) => b.size,
            Some(Base::Local(b)) => b.size,
            None => 0,
        };
        if self.connection().is_some() {
            return edit_question_lines(self.name(), Some(size), true, &q.kind, &q.path, host);
        }
        match &q.kind {
            EditQuestionKind::Changed { size: now, .. } => vec![
                tr!(
                    safety,
                    "Another program changed \u{201c}{name}\u{201d} since you opened it",
                    name = name
                ),
                tr!(
                    safety,
                    "{path}: {before} when you opened it, {now} now",
                    path = path,
                    before = human_size(size),
                    now = human_size(*now)
                ),
                tr!(
                    safety,
                    "Overwrite theirs replaces that version with yours; Don\u{2019}t save writes nothing."
                )
                .into(),
            ],
            EditQuestionKind::Missing => vec![
                tr!(
                    safety,
                    "\u{201c}{name}\u{201d} is no longer on this computer",
                    name = name
                ),
                tr!(
                    safety,
                    "{path} was deleted or moved since you opened it.",
                    path = path
                ),
            ],
            EditQuestionKind::Retargeted { now } => vec![
                tr!(
                    safety,
                    "\u{201c}{name}\u{201d} is not the file you opened any more",
                    name = name
                ),
                tr!(safety, ctx = "text editor", "Opened: {path}", path = path),
                tr!(safety, ctx = "text editor", "Now: {path}", path = display_name(now)),
                tr!(
                    safety,
                    "Your text is not written through a changed path; it stays in this tab."
                )
                .into(),
            ],
            EditQuestionKind::OwnerChange { .. } | EditQuestionKind::AttributesLost { .. } => vec![
                tr!(
                    safety,
                    "\u{201c}{name}\u{201d} belongs to another user of this computer",
                    name = name
                ),
                tr!(
                    safety,
                    "{path} would belong to you after the save. Nothing is written yet.",
                    path = path
                ),
            ],
        }
    }

    /// What needs an answer or was said, at most one row of each.
    fn asks(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let host = self.host(cx);
        let prod = self.is_prod(cx);
        let mut out = Vec::new();
        let button = |id: &'static str, says: String, danger: bool| {
            focusable_flat(div().id(id))
                .debug_selector(move || id.into())
                .px(px(10.0))
                .h(px(24.0))
                .flex_none()
                .flex()
                .items_center()
                .rounded(px(size::R_SM))
                .border_1()
                .border_color(c(if danger { color::ERROR } else { color::BORDER }))
                .cursor_pointer()
                .text_color(c(if danger { color::ERROR } else { color::TEXT }))
                .hover(|d| d.bg(c(color::HOVER)))
                .child(says)
        };
        let card = |lines: Vec<String>, sign: u32| {
            let mut lines = lines.into_iter();
            div()
                .flex_none()
                .px_2()
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap_1()
                .bg(c(color::RAISED))
                .border_b_1()
                .border_color(c(sign))
                .text_size(px(size::UI_SECONDARY))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_color(c(color::TEXT))
                        .child(icon("info", 14.0, sign))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(lines.next().unwrap_or_default()),
                        ),
                )
                .children(lines.map(|l| div().text_color(c(color::TEXT_SECONDARY)).child(l)))
        };
        let row = || div().flex().flex_wrap().items_center().gap_2().pt(px(2.0));
        if let Some(q) = &self.question {
            let go = match q.kind {
                EditQuestionKind::Changed { .. } => {
                    Some(tr!(button, ctx = "text editor", "Overwrite theirs"))
                }
                EditQuestionKind::Missing => Some(tr!(button, "Create it again")),
                EditQuestionKind::Retargeted { .. } => None,
                EditQuestionKind::OwnerChange { .. } | EditQuestionKind::AttributesLost { .. } => {
                    Some(tr!(button, ctx = "text editor", "Save anyway"))
                }
            };
            out.push(
                card(self.question_lines(q, &host), color::WARN)
                    .debug_selector(|| "editor-question".into())
                    .child(
                        row()
                            .child(
                                button(
                                    "editor-keep",
                                    tr!(button, "Don\u{2019}t save").into(),
                                    false,
                                )
                                .track_focus(&self.buttons)
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.answer(EditAnswer::Keep, w, cx)),
                                ),
                            )
                            .children(go.map(|says| {
                                let says = match self.answer_armed {
                                    true => tr!(safety, "Press again: {discard}", discard = says),
                                    false => says.into(),
                                };
                                button("editor-go-on", says, true).on_click(
                                    cx.listener(|v, _, w, cx| v.answer(EditAnswer::Proceed, w, cx)),
                                )
                            }))
                            .child(
                                div()
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(tr!("Esc: don\u{2019}t save \u{b7} F6: to the buttons")),
                            ),
                    )
                    .into_any_element(),
            );
        } else if self.armed {
            let path = display_name(&self.path).into_owned();
            let empty = self
                .buffer()
                .is_some_and(|b| b.lines() == 1 && b.line(0).is_empty());
            let mut lines = vec![match prod {
                true => tr!(
                    safety,
                    "Save to production: {path} on {host}?",
                    path = path,
                    host = host
                ),
                false => tr!(safety, "Save {path} on {host}?", path = path, host = host),
            }];
            if empty {
                lines.push(
                    tr!(
                        safety,
                        "The file is now empty: uploading empties it on the server too."
                    )
                    .into(),
                );
            }
            out.push(
                card(lines, if prod { color::PROD } else { color::WARN })
                    .child(
                        row()
                            .child(
                                button(
                                    "editor-not",
                                    tr!(button, ctx = "files card", "Cancel").into(),
                                    false,
                                )
                                .track_focus(&self.buttons)
                                .on_click(cx.listener(|v, _, w, cx| v.escape(w, cx))),
                            )
                            .child(
                                button(
                                    "editor-save-now",
                                    tr!(button, ctx = "text editor", "Save").into(),
                                    true,
                                )
                                .on_click(cx.listener(
                                    |v, _, w, cx| {
                                        v.save(cx);
                                        w.focus(&v.focus, cx);
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if let Some((text, kind)) = &self.note {
            let sign = match kind {
                Note::Said => color::TEXT_TERTIARY,
                Note::Warning => color::WARN,
                Note::Error => color::ERROR,
            };
            out.push(
                card(vec![text.clone()], sign)
                    .debug_selector(|| "editor-note".into())
                    .when(self.offer_utf8, |d| {
                        d.child(
                            row().child(
                                button(
                                    "editor-utf8",
                                    tr!(button, "Write this file as UTF-8").into(),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |v, _, w, cx| {
                                        if let State::Open(b) = &mut v.state {
                                            b.to_utf8();
                                        }
                                        w.focus(&v.focus, cx);
                                        v.changed(Ok(()), w, cx);
                                    },
                                )),
                            ),
                        )
                    })
                    .into_any_element(),
            );
        }
        out
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let f = self.find.as_ref()?;
        let replaces = !self.read_only();
        let step = |id: &'static str, glyph: &'static str, says: &'static str| {
            focusable_flat(div().id(id))
                .size(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|d| d.bg(c(color::HOVER)))
                .child(icon(glyph, 14.0, color::TEXT_SECONDARY))
                .tooltip(tip(says, &[]))
        };
        let field = |f: &Entity<TextInput>| {
            (div().key_context("TextInput").w(px(200.0)).min_w_0()).child(f.clone())
        };
        let found = match f.found {
            0 if f.what.read(cx).text().is_empty() => String::new(),
            0 if self.part.is_some() => tr!("not in this part").into(),
            0 => tr!(ctx = "text editor", "Not found").into(),
            n if n > MANY => tr!("more than {n} found", n = MANY),
            n => trn!(n = n, one = "{n} found", other = "{n} found"),
        };
        Some(
            div()
                .flex_none()
                .on_key_down(cx.listener(Self::find_key))
                .px_2()
                .py(px(4.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .child(field(&f.what))
                .child(
                    step(
                        "editor-find-prev",
                        "chevron-up",
                        tr!(ctx = "text editor", "Previous match"),
                    )
                    .on_click(cx.listener(|v, _, w, cx| v.find_next(true, w, cx))),
                )
                .child(
                    step(
                        "editor-find-next",
                        "chevron-down",
                        tr!(ctx = "text editor", "Next match"),
                    )
                    .on_click(cx.listener(|v, _, w, cx| v.find_next(false, w, cx))),
                )
                .child(
                    flat("editor-find-case", "Aa") // l10n: not-ui sign for upper and lower case
                        .when(f.case, |d| {
                            d.bg(c(color::SELECTED)).text_color(c(color::TEXT))
                        })
                        .tooltip(tip(tr!("Upper and lower case count"), &[]))
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(f) = &mut v.find {
                                f.case = !f.case;
                            }
                            v.sought(cx);
                        })),
                )
                .when(replaces, |d| {
                    d.child(field(&f.with))
                        .child(
                            flat(
                                "editor-replace",
                                tr!(button, ctx = "text editor", "Replace"),
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.replace(false, w, cx))),
                        )
                        .child(
                            flat(
                                "editor-replace-all",
                                tr!(button, ctx = "text editor", "Replace all"),
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.replace(true, w, cx))),
                        )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(60.0))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(found),
                )
                .child(
                    step("editor-find-close", "close", tr!(ctx = "preview", "Close")).on_click(
                        cx.listener(|v, _, w, cx| {
                            v.find = None;
                            w.focus(&v.focus, cx);
                            cx.notify();
                        }),
                    ),
                ),
        )
    }

    fn body(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let say = |text: String, bad: bool| {
            div()
                .size_full()
                .p_4()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(c(color::TEXT_SECONDARY))
                .when(bad, |d| d.child(icon("info", 16.0, color::WARN)))
                .child(div().min_w_0().max_w(px(560.0)).child(text))
                .into_any_element()
        };
        let b = match &self.state {
            State::Loading => return say(tr!("Reading the file\u{2026}").into(), false),
            State::Failed(why) => return say(display_name(why).into_owned(), true),
            State::Open(b) => b,
        };
        let focused = self.focus.is_focused(window);
        let (view, focus) = (cx.entity(), self.focus.clone());
        let list = uniform_list(
            "editor-rows",
            b.lines(),
            cx.processor(move |v: &mut Self, range: Range<usize>, window, _| {
                range.map(|i| v.row(i, focused, window)).collect::<Vec<_>>()
            }),
        )
        .size_full()
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(self.widest))
        .track_scroll(&self.scroll)
        .font_family(theme::MONO_FONT)
        .text_size(px(size::UI_TEXT));
        div()
            .id("editor-text")
            .debug_selector(|| "editor-text".into())
            .size_full()
            .relative()
            .cursor_text()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _, _, _| v.dragging = false),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| {
                        let handler = ElementInputHandler::new(bounds, view);
                        myxterm_ui_scale::handle_input(window, &focus, handler, cx);
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(crate::page_scroll::tracked_rows(
                "editor-rows-bar",
                div().size_full(),
                &self.scroll,
                list,
            ))
            .into_any_element()
    }
}

fn pick(b: &mut Buffer, hit: Sel) {
    b.go_to(hit.anchor, false);
    b.go_to(hit.head, true);
}

fn widest(b: &Buffer) -> usize {
    (0..b.lines()).max_by_key(|l| b.line(*l).len()).unwrap_or(0)
}

fn flat(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    focusable_flat(div().id(id))
        .debug_selector(move || id.into())
        .px(px(8.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .cursor_pointer()
        .text_color(c(color::TEXT_SECONDARY))
        .hover(|d| d.bg(c(color::HOVER)))
        .child(label)
}

/// The colours are roles of the theme that can be read on every plane (theme.rs has the test).
fn ink_of(ink: Ink) -> u32 {
    match ink {
        Ink::Comment => color::TEXT_TERTIARY,
        Ink::Text => color::ENV_GREEN,
        Ink::Number => color::ENV_ORANGE,
        Ink::Word => color::ENV_VIOLET,
        Ink::Name => color::ENV_BLUE,
        Ink::Mark => color::ACCENT,
    }
}

/// One line of the text, laid out; `composed` is underlined.
fn shape(text: String, composed: Option<Range<usize>>, col: u32, window: &Window) -> ShapedLine {
    shape_in(text, composed, col, &[], window)
}

/// The same with `inks` over parts of it, in order.
fn shape_in(
    text: String,
    composed: Option<Range<usize>>,
    col: u32,
    inks: &[(Range<usize>, u32)],
    window: &Window,
) -> ShapedLine {
    let run = |len: usize, under: bool, col: u32| TextRun {
        len,
        font: gpui::font(theme::MONO_FONT),
        color: c(col),
        background_color: None,
        underline: under.then(|| UnderlineStyle {
            color: Some(c(col)),
            thickness: px(1.0),
            wavy: false,
        }),
        strikethrough: None,
    };
    let all = text.len();
    let mut runs = Vec::with_capacity(inks.len() * 2 + 3);
    let mut at = 0;
    let marked = composed.map(|r| (r, true, col));
    let inked = inks.iter().map(|(r, ink)| (r.clone(), false, *ink));
    for (r, under, ink) in marked.into_iter().chain(inked) {
        let (from, to) = (r.start.max(at), r.end.min(all));
        if from >= to {
            continue;
        }
        runs.push(run(from - at, false, col));
        runs.push(run(to - from, under, ink));
        at = to;
    }
    runs.push(run(all - at, false, col));
    runs.retain(|r| r.len > 0);
    (window.text_system()).shape_line(text.into(), px(size::UI_TEXT), &runs, None)
}

/// A path as people write it: Windows puts `\\\\?\\` before the real one.
fn shown_path(path: &std::path::Path) -> String {
    let text = path.display().to_string();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    match text.strip_prefix(r"\\?\") {
        Some(plain) if cfg!(windows) => plain.to_owned(),
        _ => text,
    }
}

/// Byte offsets of `text` from UTF-16 ones, and back.
fn from_utf16(text: &str, at: usize) -> usize {
    let mut n = 0;
    for (i, ch) in text.char_indices() {
        if n >= at {
            return i;
        }
        n += ch.len_utf16();
    }
    text.len()
}

fn to_utf16(text: &str, at: usize) -> usize {
    text[..at].encode_utf16().count()
}

/// Input methods see the cursor's line only, with what they compose in it: any other text would mean counting through
/// the whole file at every key.
impl EditorView {
    fn input_line(&self) -> Option<(String, usize)> {
        let b = self.buffer()?;
        let mut line = b.line(b.sel.head.line).to_owned();
        let at = b.sel.head.col;
        if let Some(made) = &self.composing {
            line.insert_str(at, &made.text);
        }
        Some((line, at))
    }
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (line, _) = self.input_line()?;
        let r = from_utf16(&line, range.start)..from_utf16(&line, range.end);
        actual.replace(to_utf16(&line, r.start)..to_utf16(&line, r.end));
        line.get(r).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (line, at) = self.input_line()?;
        let sel = self.buffer()?.sel;
        let range = match &self.composing {
            Some(made) => at + made.at..at + made.at,
            None if sel.start().line == sel.end().line => sel.start().col..sel.end().col,
            None => at..at,
        };
        Some(UTF16Selection {
            range: to_utf16(&line, range.start)..to_utf16(&line, range.end),
            reversed: sel.head < sel.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Some((line, _)), State::Open(b), None) =
            (self.input_line(), &mut self.state, &self.composing)
        {
            let i = b.sel.head.line;
            b.go_to(Pos::new(i, from_utf16(&line, range.start)), false);
            b.go_to(Pos::new(i, from_utf16(&line, range.end)), true);
        }
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        self.input_line().map(|(l, _)| l.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let (line, at) = self.input_line()?;
        let made = self.composing.as_ref()?;
        Some(to_utf16(&line, at)..to_utf16(&line, at + made.text.len()))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(made) = self.composing.take()
            && let State::Open(b) = &mut self.state
        {
            let done = b.type_text(&made.text);
            self.changed(done, window, cx);
        }
        window.notify_text_input_changed(&self.focus);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only() {
            return;
        }
        // Enter, Tab and Backspace are keys of their own.
        let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
        let composed = self.composing.take().is_some();
        let line = self.input_line();
        let State::Open(b) = &mut self.state else {
            return;
        };
        if text.is_empty() && !composed && range.is_none() {
            return;
        }
        // A place an input method names, such as the letter an accent goes onto.
        if let (Some(r), Some((line, _)), false) = (range, line, composed) {
            let i = b.sel.head.line;
            b.go_to(Pos::new(i, from_utf16(&line, r.start)), false);
            b.go_to(Pos::new(i, from_utf16(&line, r.end)), true);
        }
        let done = match text.is_empty() {
            true => Ok(()),
            false => b.type_text(&text),
        };
        self.changed(done, window, cx);
        window.notify_text_input_changed(&self.focus);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only() {
            return;
        }
        let text: String = text.chars().filter(|ch| !ch.is_control()).collect();
        let line = self.input_line();
        let State::Open(b) = &mut self.state else {
            return;
        };
        if self.composing.is_none() {
            if let (Some(r), Some((line, _))) = (range, line) {
                let i = b.sel.head.line;
                b.go_to(Pos::new(i, from_utf16(&line, r.start)), false);
                b.go_to(Pos::new(i, from_utf16(&line, r.end)), true);
            }
            if !b.sel.is_empty() {
                b.delete();
            }
        }
        let at = selected.map_or(text.len(), |r| from_utf16(&text, r.end));
        self.composing = (!text.is_empty()).then_some(Composing { text, at });
        self.show_cursor(window, cx);
        window.notify_text_input_changed(&self.focus);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (line, _) = self.input_line()?;
        let row = self.buffer()?.sel.head.line;
        let shown = Shown::of(&line);
        let drawn = shape(shown.text.clone(), None, color::TEXT, window);
        let handle = self.scroll.0.borrow().base_handle.clone();
        let from = handle.bounds().origin + handle.offset();
        let left = from.x + self.gutter(window);
        let x = |at: usize| left + drawn.x_for_index(shown.from_line(from_utf16(&line, at)));
        let top = from.y + px(row as f32 * ROW_H);
        Some(Bounds::from_corners(
            point(x(range.start), top),
            point(x(range.end), top + px(ROW_H)),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        (self.bounds_for_range(range, bounds, window, cx))
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let p = self.pos_at(at, window)?;
        let b = self.buffer()?;
        (p.line == b.sel.head.line).then(|| to_utf16(b.line(p.line), p.col))
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.body(window, cx);
        div()
            .id("editor-tab")
            .size_full()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            // From the menus and the command palette, wherever the keyboard is in the tab.
            .on_action(cx.listener(|v, _: &crate::Copy, _, cx| {
                v.copy(cx);
            }))
            .on_action(cx.listener(|v, _: &crate::Paste, w, cx| v.paste(w, cx)))
            .on_action(cx.listener(|v, _: &crate::Find, w, cx| v.open_find(w, cx)))
            .on_action(cx.listener(|v, k: &Key, w, cx| v.act(k, w, cx)))
            .child(self.strip(cx))
            .children(self.bar(cx))
            .children(self.asks(cx))
            .children(self.encoding_list(cx))
            .children(self.find_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .child(body),
            )
    }
}

#[cfg(test)]
#[path = "editor_view_tests.rs"]
mod tests;
