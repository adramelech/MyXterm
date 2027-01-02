//! An editor tab's encrypted draft (EDIT-103): written while there is unsaved text, removed with it, and offered when the same
//! file is opened after MyXterm ended without asking. A child of `editor_view.rs`; what it stands on is `drafts.rs`.

use super::*;
use crate::drafts::{self, Drafts, Keep};
use myxterm_drafts::{About, Error, Id, Left, Store, Whose};
use std::time::Duration;
use zeroize::Zeroizing;

/// So long after a change it is written; a long text less often.
const SOON: Duration = Duration::from_secs(3);
const LATER: Duration = Duration::from_secs(20);
const LONG: usize = 1 << 20;

/// Why this text has no draft, with drafts switched on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Without {
    Root,
    Prod,
    /// A server that nobody said the environment of.
    Untagged,
    /// It looks like a secret, and nobody asked for one.
    Secret,
}

#[derive(Default)]
pub(super) struct Drafting {
    /// This tab's own.
    own: Option<(Arc<Store>, Id)>,
    /// The text that was written last.
    done: Option<TextId>,
    /// One waits for its time, or is being written.
    task: Option<gpui::Task<()>>,
    /// A person asked for one though the file looks like a secret.
    asked: bool,
    /// The text has a secret in it.
    secret: bool,
    /// What another run left of this file.
    offer: Option<Left>,
    armed: bool,
    /// "Not now", or its text is in the tab.
    answered: bool,
    /// The one whose text was put in: gone when that is saved or thrown away.
    old: Option<Id>,
    /// The text was put in over a file that had changed since it was typed: the next draft says so too, until it is saved.
    pub(super) older: bool,
    /// Only said once.
    failed: bool,
}

pub(super) fn watch(cx: &mut Context<EditorView>) -> [gpui::Subscription; 3] {
    [
        cx.observe_self(EditorView::draft_look),
        cx.observe_global::<Drafts>(EditorView::draft_look),
        cx.on_release(|v, cx| {
            // The close was asked about.
            if v.unsaved() {
                v.draft_old_gone(cx);
            }
            v.draft_gone(cx);
        }),
    ]
}

impl EditorView {
    /// Whose file it is. `None`: not read yet.
    fn whose(&self) -> Option<Whose> {
        Some(match self.base.as_ref()? {
            Base::Local(_) => Whose::Here,
            Base::Remote(_, origin, way) => Whose::Server {
                label: origin.host.clone(),
                keys: way.keys.clone(),
                way: way.whole().to_owned(),
                words: way.words.clone(),
            },
        })
    }

    fn base_hash(&self) -> &str {
        match &self.base {
            Some(Base::Local(b)) => &b.sha256,
            Some(Base::Remote(b, ..)) => &b.sha256,
            None => "",
        }
    }

    /// Drafts are on, and this file has none.
    pub(super) fn without_draft(&self, cx: &App) -> Option<Without> {
        let keep = drafts::keep(cx);
        let root = self.connection().is_some_and(|c| c.read(cx).is_root());
        if keep == Keep::Never {
            None
        } else if root {
            Some(Without::Root)
        } else if self.is_prod(cx) && keep != Keep::Always {
            Some(Without::Prod)
        } else if self.is_server() && keep != Keep::Always && !self.is_known(cx) {
            Some(Without::Untagged)
        } else if !self.drafting.asked && self.looks_secret() {
            Some(Without::Secret)
        } else {
            None
        }
    }

    fn is_server(&self) -> bool {
        matches!(self.place, Place::Remote(_))
    }

    fn is_known(&self, cx: &App) -> bool {
        let environment = self.environment(cx).or_else(|| self.from.clone());
        drafts::known_not_prod(environment.as_deref())
    }

    fn looks_secret(&self) -> bool {
        self.drafting.secret
            || myxterm_drafts::path_is_secret(&self.path)
            || myxterm_drafts::path_is_secret(&self.asked)
    }

    /// Something changed: is there a draft to write, to remove or to offer?
    fn draft_look(&mut self, cx: &mut Context<Self>) {
        // Also with drafts off, while a text is left.
        self.draft_offer(cx);
        let Some(store) = drafts::store(cx) else {
            // Switched off: this tab's own is deleted already.
            (self.drafting.own, self.drafting.task, self.drafting.done) = (None, None, None);
            return;
        };
        if !self.unsaved() || self.without_draft(cx).is_some() {
            return self.draft_gone(cx);
        }
        let State::Open(b) = &self.state else { return };
        let same_store = (self.drafting.own.as_ref()).is_none_or(|(s, _)| Arc::ptr_eq(s, &store));
        if !same_store {
            self.drafting.own = None;
        } else if self.drafting.task.is_some() || self.drafting.done == Some(b.state()) {
            return;
        }
        let wait = if b.size() > LONG { LATER } else { SOON };
        self.drafting.task = Some(cx.spawn(async move |v, cx| {
            cx.background_executor().timer(wait).await;
            let Ok(Some(work)) = v.update(cx, |v, cx| v.draft_write(cx)) else {
                let _ = v.update(cx, |v, _| v.drafting.task = None);
                return;
            };
            let (text, done) = work.await;
            let _ = v.update(cx, |v, cx| v.draft_written(text, done, cx));
        }));
    }

    /// Takes the text as it is now. `Ok(false)`: it has a secret in it.
    fn draft_write(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Task<(TextId, Result<bool, Error>)>> {
        if !self.unsaved() || self.without_draft(cx).is_some() {
            return None;
        }
        let store = drafts::store(cx)?;
        let whose = self.whose()?;
        let environment = self.environment(cx).or_else(|| self.from.clone());
        let State::Open(b) = &self.state else {
            return None;
        };
        let state = b.state();
        let (text, encoding) = b.draft();
        let text = Zeroizing::new(text);
        let about = About {
            whose,
            path: self.path.clone(),
            environment,
            encoding: encoding.into(),
            base: self.base_hash().to_owned(),
            older: self.drafting.older,
            at: drafts::now(),
        };
        let own = (self.drafting.own).get_or_insert_with(|| (store.clone(), store.id()));
        let (store, id) = own.clone();
        let asked = self.drafting.asked;
        Some(cx.background_spawn(async move {
            if !asked && myxterm_drafts::text_is_secret(&text) {
                let gone = store.remove(&id).map_err(Error::from);
                return (state, gone.map(|()| false));
            }
            (state, store.put(&id, &about, &text).map(|()| true))
        }))
    }

    fn draft_written(&mut self, text: TextId, done: Result<bool, Error>, cx: &mut Context<Self>) {
        self.drafting.task = None;
        // Also after an error: it is tried again with the next change.
        self.drafting.done = Some(text);
        match done {
            Ok(true) => self.drafting.failed = false,
            Ok(false) => {
                (self.drafting.own, self.drafting.secret) = (None, true);
                cx.notify();
            }
            Err(why) if !self.drafting.failed => {
                self.drafting.failed = true;
                self.say(
                    tr!("No draft of this text could be kept: {why}", why = why),
                    Note::Warning,
                );
                cx.notify();
            }
            Err(_) => {}
        }
        // Typed or saved meanwhile.
        self.draft_look(cx);
    }

    /// This tab's own draft goes. One that is being written now isn't any more ([`Store::remove`]).
    fn draft_gone(&mut self, cx: &mut App) {
        (self.drafting.task, self.drafting.done) = (None, None);
        if let Some((store, id)) = self.drafting.own.take() {
            cx.background_spawn(async move { store.remove(&id) })
                .detach();
        }
    }

    /// The text that was put in is saved, or was thrown away.
    pub(super) fn draft_old_gone(&mut self, cx: &mut App) {
        self.drafting.older = false;
        if let Some(id) = self.drafting.old.take() {
            drafts::delete(&id, cx);
        }
    }

    /// The button "no draft": a person wants one, or doesn't any more.
    pub(super) fn draft_turn(&mut self, cx: &mut Context<Self>) {
        match self.without_draft(cx) {
            Some(Without::Secret) => self.drafting.asked = true,
            _ => (self.drafting.asked, self.drafting.done) = (false, None),
        }
        cx.notify();
    }

    /// What the bar says about it, and whether a press changes that. `None`: nothing worth saying.
    pub(super) fn draft_says(&self, cx: &App) -> Option<(&'static str, &'static str, bool)> {
        if self.read_only() || self.base.is_none() {
            return None;
        }
        let none = tr!(ctx = "text editor", "no draft");
        match self.without_draft(cx) {
            Some(Without::Root) => Some((
                none,
                tr!("Files opened as root never get a draft on this computer."),
                false,
            )),
            Some(Without::Prod) => Some((
                none,
                tr!("Settings > Files keeps no drafts of files from production servers."),
                false,
            )),
            Some(Without::Untagged) => Some((
                none,
                tr!(
                    "Nobody said which environment this server is, so it may be production: Settings > Files keeps drafts of its files only with Always. Give the session an environment to change that."
                ),
                false,
            )),
            Some(Without::Secret) => Some((
                none,
                tr!(
                    "This file looks like a secret, so its unsaved text isn\u{2019}t kept on this computer. Press to keep an encrypted draft until you save or close it."
                ),
                true,
            )),
            None if self.drafting.asked && self.looks_secret() => Some((
                tr!(ctx = "text editor", "draft on"),
                tr!(
                    "Unsaved text of this file is kept encrypted on this computer. Press to stop and delete it."
                ),
                true,
            )),
            None => None,
        }
    }

    // What another run left.

    fn draft_offer(&mut self, cx: &mut Context<Self>) {
        // Asked with every change of every tab, and there is hardly ever one.
        if drafts::left(cx).is_empty() && self.drafting.offer.is_none() {
            return;
        }
        let offer = match self.whose() {
            Some(whose) if !self.drafting.answered && !self.read_only() => {
                drafts::left_of(&whose, &self.path, cx)
            }
            _ => None,
        };
        let id = |l: &Option<Left>| l.as_ref().map(|l| l.id.clone());
        if id(&offer) != id(&self.drafting.offer) {
            (self.drafting.offer, self.drafting.armed) = (offer, false);
            cx.notify();
        }
    }

    fn draft_put_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let (Some(left), Some(store)) = (self.drafting.offer.clone(), drafts::reader(cx)) else {
            return;
        };
        let State::Open(b) = &self.state else { return };
        if b.dirty() || self.waits.is_some() {
            self.say(
                tr!("Save or undo your changes first: the draft replaces all of the text in this tab.")
                    .into(),
                Note::Warning,
            );
            return cx.notify();
        }
        self.reads += 1;
        let n = self.reads;
        self.waits = Some(Waits::Disk(n));
        let (file, name, id) = (b.bytes(), self.name().to_owned(), left.id.clone());
        let work = cx.background_spawn(async move {
            let d = store.get(&id).map_err(|e| e.to_string())?;
            let b = Buffer::with_draft(&file, &d.text, &d.about.encoding);
            let b =
                b.map_err(|_| tr!("it doesn\u{2019}t fit the file as it is now").to_string())?;
            Ok::<_, String>(made(b, &name))
        });
        cx.spawn(async move |v, cx| {
            let new = work.await;
            let _ = v.update(cx, |v, cx| {
                if !matches!(v.waits, Some(Waits::Disk(w)) if w == n) {
                    return;
                }
                v.waits = None;
                match new {
                    Ok(new) => {
                        v.show(new);
                        v.drafting.older =
                            left.about.older || left.about.base != v.base_hash();
                        (v.guessed, v.wrong) = (false, None);
                        v.drafting.offer = None;
                        v.drafting.answered = true;
                        v.drafting.old = Some(left.id);
                        v.count_found(cx);
                    }
                    Err(why) => v.say(
                        tr!("The draft can\u{2019}t be put in: {why}. Settings > Files can copy its text.", why = why),
                        Note::Error,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn draft_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.drafting.armed, true) {
            return cx.notify();
        }
        window.focus(&self.focus, cx);
        if let Some(l) = self.drafting.offer.take() {
            drafts::delete(&l.id, cx);
        }
        self.drafting.armed = false;
        cx.notify();
    }

    /// "Not now". `false`: there was nothing to answer.
    pub(super) fn draft_not_now(&mut self) -> bool {
        self.drafting.armed = false;
        let there = self.drafting.offer.take().is_some();
        self.drafting.answered |= there;
        there
    }

    /// The card's lines, while there is one to offer.
    pub(super) fn draft_lines(&self) -> Option<Vec<String>> {
        let about = &self.drafting.offer.as_ref()?.about;
        let mut lines = vec![tr!(
            "MyXterm ended on {date} with unsaved text in this file. The text is still here",
            date = crate::workspace::when(about.at)
        )];
        // The same address can be another machine: whoever puts the text in should see where it came from.
        lines.push(tr!(
            "It was typed in {file} on {place}",
            file = about.path,
            place = drafts::place(&about.whose, about.environment.as_deref())
        ));
        if matches!(&about.whose, Whose::Server { keys: None, .. }) {
            lines.push(
                tr!(safety, "The system\u{2019}s ssh checked that server, so MyXterm doesn\u{2019}t know its key. The address and the way there are the same.")
                    .into(),
            );
        }
        if about.older || about.base != self.base_hash() {
            lines.push(
                tr!(
                    safety,
                    "The file has changed since then. The draft doesn\u{2019}t have those changes."
                )
                .into(),
            );
        }
        lines.push(
            tr!("It replaces the text in this tab, and undo brings that back. The file changes only when you save.").into(),
        );
        Some(lines)
    }

    /// The card's buttons.
    pub(super) fn draft_buttons(
        &self,
        button: impl Fn(&'static str, String, bool) -> gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> [gpui::Stateful<gpui::Div>; 3] {
        let delete = tr!(button, "Delete the draft");
        let delete = match self.drafting.armed {
            true => tr!(safety, "Press again: {discard}", discard = delete),
            false => delete.into(),
        };
        [
            button(
                "editor-draft-not",
                tr!(button, ctx = "text editor", "Not now").into(),
                false,
            )
            .track_focus(&self.buttons)
            .on_click(cx.listener(|v, _, w, cx| {
                v.draft_not_now();
                w.focus(&v.focus, cx);
                cx.notify();
            })),
            button(
                "editor-draft-in",
                tr!(button, "Put the text in").into(),
                false,
            )
            .on_click(cx.listener(|v, _, w, cx| v.draft_put_in(w, cx))),
            button("editor-draft-delete", delete, true)
                .on_click(cx.listener(|v, _, w, cx| v.draft_delete(w, cx))),
        ]
    }
}
