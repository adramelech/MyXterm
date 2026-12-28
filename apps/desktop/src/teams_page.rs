//! Settings > Teams (TEAM-001): making and joining a team, what waits for an answer, what this person could give to the team,
//! and the people. Everything is asked in the page: no dialog, and nothing takes the keyboard. What runs is in
//! `teams_run.rs`, the words are in `teams_words.rs`.

use super::sync_page::add_text;
use super::teams_run::{Bench, unavailable};
use super::teams_words as say;
use super::*;
use crate::teams_config::{self, Rewritten};
use crate::teams_disk::{self, Disk};
use myxterm_team::folder::choose;
use myxterm_team::keys::Key;
use myxterm_team::lines::{BadLine, Invite, editor_line, parse_editor_line};
use myxterm_team::list::{Person, Role};
use myxterm_team::look::Lists;
use myxterm_team::plan::{Choice, Ctx, Field, Offer, Reason, Signed, Waiting};
use myxterm_team::publish::{Item, Me, Peek, Refused, peek};
use myxterm_team::session::{Shared, tells_a_secret};
use myxterm_team::state::{Place, Standing, State, Team};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Rows of one list before "Show all", and at most.
const SHOWN: usize = 20;
const MOST: usize = 200;
/// The list of people can change so many times more: time to say it.
const FEW_LISTS: usize = 40;

#[derive(Default)]
enum Setup {
    #[default]
    No,
    Wait,
    /// The team in this folder.
    Join {
        dir: String,
        team: Peek,
    },
    /// `there`: the name of a team that is in the folder already.
    New {
        dir: String,
        there: Option<String>,
    },
}

/// What a folder is chosen for.
#[derive(Clone, PartialEq)]
pub(super) enum Pick {
    Join,
    New,
    /// The folder of this team has moved.
    Moved(String),
}

/// A question in the page.
#[derive(Clone, PartialEq)]
enum Ask {
    Leave,
    /// Takes somebody off the list.
    Off(Key),
    /// Removes a session for everybody.
    Drop(String),
    /// "Use the team's" for a session, when that changes more than a word: the version whose values are shown.
    Theirs(String, String),
    /// Somebody who is to come on the list: their name, their key and its code are looked at first.
    Add(String, Key),
}

/// What goes to the team only when it is ticked, each time (review S1).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tick {
    User,
    Notes,
    Query,
}

struct Inputs {
    /// An invitation, a code, or the line of somebody who wants to edit.
    line: Entity<TextInput>,
    name: Entity<TextInput>,
    mine: Entity<TextInput>,
    user: Entity<TextInput>,
}

#[derive(Default)]
pub(crate) struct Page {
    /// Sessions of the team that was in this folder before, which the person wants in the new one although they haven't opened
    /// them or go elsewhere with them.
    also: BTreeSet<String>,
    notice: Option<(String, bool)>,
    setup: Setup,
    /// Answers of an earlier attempt are dropped.
    seq: u64,
    /// The team whose details are open. With one team it is that one.
    team: Option<String>,
    all: bool,
    ask: Option<Ask>,
    /// The line this person sends to an owner.
    mine: Option<String>,
    ticks: HashSet<(String, Tick)>,
    /// Sessions whose names this person's ssh config changes: found when they were to be published.
    real: HashMap<String, Vec<Rewritten>>,
    inputs: Option<Inputs>,
    facts: RefCell<Option<(u64, u64, Rc<Facts>)>>,
}

impl Page {
    pub fn say(&mut self, text: String, bad: bool) {
        self.notice = Some((text, bad));
    }

    pub fn open_team(&mut self, id: Option<String>) {
        self.team = id.or(self.team.take());
    }
}

/// What is to be said about one team's sessions. Worked out once for each change.
#[derive(Default)]
struct One {
    waiting: Vec<Waiting>,
    offers: Vec<Offer>,
    off: Vec<Off>,
    /// Differs from the team here.
    differs: Vec<Differs>,
    /// Not here, because the person deleted it or left it out.
    hidden: Vec<(String, String)>,
    /// Files that aren't as they should be, and whether this computer may sign its version again.
    files: Vec<(String, String, Standing, bool)>,
    here: usize,
    /// Every session of the team with who signed it, the newest first.
    signed: Vec<Signed>,
}

/// What went off with an old place.
struct Off {
    id: String,
    name: String,
    what: String,
    /// Where it leads now, and where it would be put back.
    place: String,
}

struct Differs {
    /// The session here.
    entry: String,
    id: String,
    name: String,
    fields: String,
    /// Where the team says it is, when that isn't where it leads here.
    place: Option<String>,
    /// What the team has instead, when that is to be seen first, and the version that says it.
    first: Option<(String, Vec<String>)>,
}

type Facts = BTreeMap<String, One>;

/// How a publishing ended.
#[derive(Default)]
struct Published {
    /// The session here, and its id in the team.
    done: Vec<(String, String)>,
    real: Vec<(String, Vec<Rewritten>)>,
    failed: Vec<(String, String)>,
}

fn bad_line(e: BadLine) -> &'static str {
    match e {
        BadLine::Other => tr!("This isn't the right line. Copy all of it, from MyXterm."),
        BadLine::Damaged => tr!("The line was cut or changed on its way. Copy all of it."),
        BadLine::Newer => tr!("The line comes from a newer MyXterm. Update this one."),
    }
}

fn not_this_team() -> &'static str {
    tr!(
        safety,
        "This isn't the code or the invitation of this team. If you copied all of it, somebody may have put another team into the folder."
    )
}

/// Looks into the picked folder.
fn look_into(picked: &Path, pick: &Pick) -> Result<Setup, String> {
    let disk = Disk::here()?;
    let dir = choose(picked, &disk.private()).map_err(|e| say::bad_folder(&e))?;
    let dir = dir.to_string_lossy().into_owned();
    let store = teams_run::folder(&dir).map_err(|e| say::refused(&e))?;
    let there = peek(&store);
    match (pick, there) {
        (Pick::New, Err(Refused::NoTeam)) => Ok(Setup::New { dir, there: None }),
        (Pick::New, Ok(t)) => Ok(Setup::New {
            dir,
            there: Some(t.name),
        }),
        (Pick::Moved(id), Ok(t)) if t.id != *id => {
            Err(tr!(safety, "This folder belongs to another team.").into())
        }
        (_, Ok(team)) => Ok(Setup::Join { dir, team }),
        (_, Err(e)) => Err(say::refused(&e)),
    }
}

/// `b` with the addresses that this person's ssh config makes of its names. `None`: the config adds a way of its own.
fn real_address(mut b: Shared, all: &[Rewritten]) -> Option<Shared> {
    if all.iter().any(|r| r.to.through.is_some()) {
        return None;
    }
    let of = |name: &str| all.iter().find(|r| r.name == name);
    let port = |r: &Rewritten| r.to.port.parse::<u16>().ok();
    if let Some(j) = &b.jump {
        let hops: Option<Vec<String>> = (j.split(','))
            .map(|h| {
                let (user, host, own) = connect::parse_destination(h.trim()).ok()?;
                let r = of(&host);
                let to = r.map_or(host.as_str(), |r| r.to.host.as_str());
                let at = own.or_else(|| r.filter(|r| r.port).and_then(port));
                let to = match at {
                    Some(p) if to.contains(':') => format!("[{to}]:{p}"),
                    Some(p) => format!("{to}:{p}"),
                    None => to.to_owned(),
                };
                Some(user.map_or_else(|| to.clone(), |u| format!("{u}@{to}")))
            })
            .collect();
        b.jump = Some(hops?.join(","));
    }
    if let Some(r) = all.iter().find(|r| r.name == b.host) {
        if r.port {
            b.port = port(r);
        }
        b.host.clone_from(&r.to.host);
    }
    Some(b)
}

fn publish_all(
    b: &mut Bench<'_>,
    team: &str,
    what: Vec<(Entry, Offer, bool)>,
    sessions: &[Entry],
) -> Result<Published, Refused> {
    let mut out = Published::default();
    b.with(team, |t, store, key, now| {
        for (e, o, real) in what {
            let name = say::plain(&o.name);
            // Where it leads is what the team says already: the name was looked at when that went out.
            let same = (o.new.as_ref().ok().zip(o.old.as_ref()))
                .is_some_and(|(n, o)| Place::shared(n) == Place::shared(o));
            let body = match o.new {
                Ok(b) => b,
                Err(u) => {
                    out.failed.push((name, say::unfit_text(u)));
                    continue;
                }
            };
            // A name that only this computer knows would be another host, or none, for everybody else (review M5).
            let asked = if same {
                Some(Vec::new())
            } else {
                teams_config::rewritten(&e, None).or_else(teams_config::nothing)
            };
            let Some(changed) = asked else {
                // Unknown isn't "as it is": nobody could say afterwards where it leads.
                let why = tr!(
                    "Your ssh config couldn't be asked about this name, so it wasn't published."
                );
                out.failed.push((name, why.into()));
                continue;
            };
            let body = match (changed.is_empty(), real) {
                (true, _) => Some(body),
                (false, true) => real_address(body, &changed),
                (false, false) => None,
            };
            let Some(body) = body else {
                out.real.push((o.entry, changed));
                continue;
            };
            let item = Item::Session {
                id: o.id,
                body: Box::new(body),
            };
            match t.publish(store, &item, sessions, key, now) {
                Ok(id) => out.done.push((o.entry, id)),
                // The folder is gone: the rest would say the same.
                Err(e @ Refused::Folder(_)) if out.done.is_empty() => return Err(e),
                Err(e) => out.failed.push((name, say::refused(&e))),
            }
        }
        Ok(())
    })?;
    Ok(out)
}

/// `o` with what the person ticked for this time.
fn ticked(mut o: Offer, e: &Entry, on: impl Fn(Tick) -> bool) -> Offer {
    if let Ok(b) = &mut o.new {
        if on(Tick::User) {
            b.user.clone_from(&e.user);
        }
        // The second net only; the row says so.
        let safe = |n: &&String| !tells_a_secret(n);
        if on(Tick::Notes)
            && let Some(n) = e.notes.as_ref().filter(safe)
        {
            b.notes = Some(n.clone());
        }
        if on(Tick::Query) && b.url.is_some() {
            b.url = Some(e.web.url.trim().to_owned());
        }
    }
    o
}

impl Workspace {
    #[cfg(test)]
    pub(super) fn teams_page_team(&self) -> Option<String> {
        self.teams_page.team.clone()
    }

    /// Settings were opened.
    pub(super) fn teams_page_init(&mut self, cx: &mut Context<Self>) {
        if self.teams_page.inputs.is_none() {
            let mut input = |text: &str, mono: bool, max: usize| {
                cx.new(|cx| {
                    let i = TextInput::new(text, "", cx).first_line_paste().max_len(max);
                    if mono { i.mono() } else { i }
                })
            };
            self.teams_page.inputs = Some(Inputs {
                line: input(tr!("Paste the line here"), true, 1024),
                name: input(tr!("Name of the team"), false, 60),
                mine: input(tr!("Your name, as the team sees it"), false, 60),
                user: input(tr!("Your user name at the hosts (optional)"), true, 64),
            });
        }
        let _ = self.teams_fresh();
    }

    fn teams_typed(&self, f: impl Fn(&Inputs) -> &Entity<TextInput>, cx: &App) -> String {
        (self.teams_page.inputs.as_ref())
            .map(|i| f(i).read(cx).text().trim().to_owned())
            .unwrap_or_default()
    }

    fn teams_clear_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(i) = &self.teams_page.inputs else {
            return;
        };
        for i in [&i.line, &i.name, &i.mine, &i.user] {
            i.clone().update(cx, |i, cx| i.set_text("", cx));
        }
    }

    fn teams_say(&mut self, text: impl Into<String>, bad: bool, cx: &mut Context<Self>) {
        self.teams_page.say(text.into(), bad);
        cx.notify();
    }

    // --- Making and joining ---

    fn teams_choose(&mut self, pick: Pick, cx: &mut Context<Self>) {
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
                let _ = this.update(cx, |ws, cx| ws.teams_picked(pick, path, cx));
            }
        })
        .detach();
    }

    pub(super) fn teams_picked(&mut self, pick: Pick, path: PathBuf, cx: &mut Context<Self>) {
        let p = &mut self.teams_page;
        p.seq += 1;
        (p.notice, p.setup) = (None, Setup::Wait);
        let seq = p.seq;
        let found = cx.background_spawn({
            let pick = pick.clone();
            async move { look_into(&path, &pick) }
        });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.teams_page.seq != seq {
                    return;
                }
                ws.teams_page.setup = Setup::No;
                match (found, pick) {
                    (Ok(Setup::Join { dir, .. }), Pick::Moved(id)) => {
                        ws.teams_moved(id, dir, cx);
                    }
                    (Ok(s), _) => ws.teams_page.setup = s,
                    (Err(e), _) => ws.teams_page.say(e, true),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn teams_moved(&mut self, id: String, dir: String, cx: &mut Context<Self>) {
        self.teams_job(
            cx,
            move |b| {
                let t = b.state.teams.iter_mut().find(|t| t.id == id);
                let t = t.ok_or(Refused::NoTeam)?;
                t.folder = dir;
                t.reset_found();
                Ok(())
            },
            |ws, done, cx| {
                if let Err(e) = done {
                    ws.teams_say(e, true, cx);
                }
            },
        );
    }

    fn teams_me(&self, dir: &str, cx: &App) -> Me {
        let store = self.store.as_ref();
        let tops: HashSet<String> = (store.into_iter())
            .flat_map(|s| s.folders())
            .filter_map(|f| f.first().cloned())
            .collect();
        Me {
            name: self.teams_typed(|i| &i.mine, cx),
            user: Some(self.teams_typed(|i| &i.user, cx)).filter(|u| !u.is_empty()),
            folder: dir.to_owned(),
            tops: tops.into_iter().collect(),
            now: 0,
        }
    }

    pub(super) fn teams_join(&mut self, cx: &mut Context<Self>) {
        let Setup::Join { dir, team } = &self.teams_page.setup else {
            return;
        };
        let (dir, id) = (dir.clone(), team.id.clone());
        let typed = self.teams_typed(|i| &i.line, cx);
        // The invitation, or the code as an owner has read it out.
        let code = myxterm_team::list::is_code(&typed, &id);
        let line = match (!typed.is_empty() && !code).then(|| Invite::parse(&typed)) {
            None => None,
            Some(Ok(l)) => Some(l),
            Some(Err(BadLine::Other)) => return self.teams_say(not_this_team(), true, cx),
            Some(Err(e)) => return self.teams_say(bad_line(e), true, cx),
        };
        let mut me = self.teams_me(&dir, cx);
        if me.user.as_deref().is_some_and(|u| !connect::valid_user(u)) {
            return self.teams_say(tr!("This user name can't be used."), true, cx);
        }
        let sessions = self.saved_entries().to_vec();
        self.teams_page.setup = Setup::Wait;
        self.teams_job(
            cx,
            move |b| {
                me.now = b.now;
                let store = teams_run::folder(&me.folder)?;
                // The folder that was shown, not another team that came into it meanwhile.
                if peek(&store)?.id != id {
                    return Err(Refused::Changed);
                }
                let id = b.state.join(&store, line.as_ref(), &me, &sessions)?;
                let t = b.state.teams.iter_mut().find(|t| t.id == id);
                if let Some(t) = t.filter(|_| code) {
                    t.check(&typed);
                }
                Ok(id)
            },
            |ws, done, cx| ws.teams_entered(done, None, cx),
        );
    }

    /// Sessions of the team that is made again in `dir`: those this person uses as the team says them, and the rest.
    fn teams_old(&self, dir: &str) -> (Vec<Signed>, Vec<Signed>) {
        let old = self.teams.state.teams.iter().find(|t| t.folder == dir);
        (old.into_iter())
            .flat_map(|t| t.signed_by(|_| true, self.saved_entries()))
            .partition(|s| s.again)
    }

    pub(super) fn teams_found(&mut self, cx: &mut Context<Self>) {
        let Setup::New { dir, there } = &self.teams_page.setup else {
            return;
        };
        let (dir, again) = (dir.clone(), there.is_some());
        let name = self.teams_typed(|i| &i.name, cx);
        let mut me = self.teams_me(&dir, cx);
        if name.is_empty() || me.name.is_empty() {
            return self.teams_say(tr!("Give the team and yourself a name."), true, cx);
        }
        // Made again after its owners were lost (review S13): what this person uses of the old one goes on under the new key.
        // What they never opened or have refused only when they have ticked it (review R2 N3).
        let mut kept: Vec<(String, Shared)> = Vec::new();
        if again {
            let (mine, rest) = self.teams_old(&dir);
            let also = &self.teams_page.also;
            let ids = (mine.iter()).chain(rest.iter().filter(|s| also.contains(&s.id)));
            let old = self.teams.state.teams.iter().find(|t| t.folder == dir);
            let base = |id: &str| old?.sessions.get(id)?.base.clone();
            kept.extend(ids.filter_map(|s| Some((s.id.clone(), base(&s.id)?))));
        }
        self.teams_page.setup = Setup::Wait;
        self.teams_job(
            cx,
            move |b| {
                me.now = b.now;
                let store = teams_run::folder(&me.folder)?;
                if peek(&store).is_ok() != again {
                    return Err(Refused::Changed);
                }
                let (key, secret) = teams_disk::new_key().map_err(Refused::System)?;
                let done = b.state.found(&store, &name, &me, &key, &secret);
                if done.is_err() {
                    teams_disk::forget_key(&secret);
                }
                done
            },
            move |ws, done, cx| ws.teams_entered(done, Some(kept), cx),
        );
    }

    /// Sessions of the team that was in the folder of team `new` before belong to `new` from now on. `only`: those, the others
    /// become the person's own.
    fn teams_follow(
        &mut self,
        new: &str,
        only: Option<&BTreeSet<String>>,
        old: impl Fn(&Team) -> bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let state = &self.teams.state;
        let Some(dir) = state.team(new).map(|t| t.folder.clone()) else {
            return Ok(());
        };
        let Some((old, secret)) = (state.teams.iter())
            .find(|t| t.folder == dir && t.id != new && old(t))
            .map(|t| (t.id.clone(), t.secret.clone()))
        else {
            return Ok(());
        };
        self.teams_write(cx, |ctx, next| {
            let ch = next.follow_new(&old, new, only, ctx);
            let mut list = ctx.sessions.to_vec();
            (ch.and_then(|c| c.apply(&mut list))).map_err(|_| teams_run::stale())?;
            Ok(list)
        })?;
        if !secret.is_empty() {
            teams_disk::forget_key(&secret);
        }
        Ok(())
    }

    /// A team was joined or made. `kept`, when it was made: sessions of a team that was in this folder before, to be published
    /// again.
    fn teams_entered(
        &mut self,
        done: Result<String, String>,
        kept: Option<Vec<(String, Shared)>>,
        cx: &mut Context<Self>,
    ) {
        self.teams_page.setup = Setup::No;
        self.teams_page.also.clear();
        let id = match done {
            Ok(id) => id,
            Err(e) => return self.teams_say(e, true, cx),
        };
        self.teams_clear_inputs(cx);
        // Its folder is there from the start, so that sessions can be put into it.
        let root = self.teams.state.team(&id).map(|t| t.root.clone());
        if let (Some(root), Some(store)) = (root, self.store.as_mut()) {
            let made = store.rewrite(|_, f, _| {
                if !f.iter().any(|f| f.first() == Some(&root)) {
                    f.push(vec![root]);
                }
            });
            if let Err(e) = made {
                self.teams_page.say(e.to_string(), true);
            }
        }
        // Without an invitation or the code anybody could have made this team: it is handed nothing (review R2 S2).
        let checked = self.teams.state.team(&id).is_some_and(|t| t.checked);
        if checked {
            let only: Option<BTreeSet<String>> =
                (kept.as_ref()).map(|k| k.iter().map(|(id, _)| id.clone()).collect());
            if let Err(e) = self.teams_follow(&id, only.as_ref(), |_| true, cx) {
                return self.teams_say(e, true, cx);
            }
        }
        self.teams_page.team = Some(id.clone());
        let said = if checked {
            tr!("You are in the team.")
        } else {
            tr!(
                safety,
                "You are in the team, but nobody has compared its code yet."
            )
        };
        self.teams_page.say(said.into(), !checked);
        if let Some(kept) = kept.filter(|k| !k.is_empty()) {
            let sessions = self.saved_entries().to_vec();
            self.teams_job(
                cx,
                move |b| {
                    b.with(&id, |t, store, key, now| {
                        for (id, body) in kept {
                            let item = Item::Session {
                                id: Some(id),
                                body: Box::new(body),
                            };
                            t.publish(store, &item, &sessions, key, now)?;
                        }
                        Ok(())
                    })
                },
                |ws, done, cx| {
                    if let Err(e) = done {
                        ws.teams_say(e, true, cx);
                    }
                },
            );
        }
        cx.notify();
    }

    fn teams_leave(&mut self, team: &str, keep: bool, cx: &mut Context<Self>) {
        self.teams_page.ask = None;
        let secret = self.teams.state.team(team).map(|t| t.secret.clone());
        if self.teams.writing {
            return self.teams_say(teams_run::busy_text(), true, cx);
        }
        let done = self.teams_write(cx, |ctx, next| {
            let ch = next.leave(team, keep, ctx);
            let mut list = ctx.sessions.to_vec();
            ch.apply(&mut list).map_err(|_| teams_run::stale())?;
            Ok(list)
        });
        match done {
            Ok(()) => {
                if let Some(s) = secret.filter(|s| !s.is_empty()) {
                    teams_disk::forget_key(&s);
                }
                self.teams_page.team = None;
                self.teams_say(
                    tr!("You have left the team. Nothing in its folder was changed."),
                    false,
                    cx,
                );
            }
            Err(e) => self.teams_say(e, true, cx),
        }
    }

    // --- Answers ---

    pub(super) fn teams_answer(
        &mut self,
        what: &[(String, String, Choice, Option<String>)],
        cx: &mut Context<Self>,
    ) {
        self.teams_page.notice = None;
        if let Err(e) = self.teams_decide(what, cx) {
            self.teams_page.say(e, true);
        }
        cx.notify();
    }

    /// The code or an invitation, typed later.
    fn teams_check(&mut self, team: &str, cx: &mut Context<Self>) {
        let typed = self.teams_typed(|i| &i.line, cx);
        let id = team.to_owned();
        let mut ok = false;
        let done = if self.teams.writing {
            Err(teams_run::busy_text())
        } else {
            self.teams_write(cx, |ctx, next| {
                let t = next.teams.iter_mut().find(|t| t.id == id);
                ok = t.is_some_and(|t| t.check(&typed));
                Ok(ctx.sessions.to_vec())
            })
        };
        match done {
            Err(e) => self.teams_say(e, true, cx),
            Ok(()) if !ok => self.teams_say(not_this_team(), true, cx),
            Ok(()) => {
                self.teams_clear_inputs(cx);
                // It was made again in the folder of one this person was in: now that is known.
                let replaced = |t: &Team| t.found.lists == Lists::OtherTeam(team.to_owned());
                match self.teams_follow(team, None, replaced, cx) {
                    Ok(()) => self.teams_say(tr!("It is the same team."), false, cx),
                    Err(e) => self.teams_say(e, true, cx),
                }
                #[cfg(feature = "agents")]
                self.agents_sync_profiles(cx);
            }
        }
    }

    // --- People ---

    /// "I want to edit": makes a key and shows the line for an owner.
    fn teams_want_to_edit(&mut self, team: &str, cx: &mut Context<Self>) {
        let name = self.teams_typed(|i| &i.mine, cx);
        if name.is_empty() {
            return self.teams_say(tr!("Type your name first."), true, cx);
        }
        let team = team.to_owned();
        self.teams_job(
            cx,
            move |b| {
                let t = b.state.teams.iter_mut().find(|t| t.id == team);
                let t = t.ok_or(Refused::NoTeam)?;
                if t.me.is_none() {
                    let (key, secret) = teams_disk::new_key().map_err(Refused::System)?;
                    (t.me, t.secret) = (Some(key.key()), secret);
                }
                t.my_name.clone_from(&name);
                let key = t.me.ok_or(Refused::NotAllowed)?;
                Ok(editor_line(&name, &key))
            },
            |ws, done, cx| match done {
                Ok(line) => {
                    ws.teams_page.mine = Some(line);
                    cx.notify();
                }
                Err(e) => ws.teams_say(e, true, cx),
            },
        );
    }

    /// The line of somebody who wants to edit was pasted: their name and key are shown before anything is signed.
    fn teams_add_look(&mut self, cx: &mut Context<Self>) {
        match parse_editor_line(&self.teams_typed(|i| &i.line, cx)) {
            Ok((name, key)) => {
                self.teams_page.notice = None;
                self.teams_page.ask = Some(Ask::Add(name, key));
                cx.notify();
            }
            Err(e) => self.teams_say(bad_line(e), true, cx),
        }
    }

    fn teams_add(&mut self, team: &str, p: Person, cx: &mut Context<Self>) {
        let team = team.to_owned();
        self.teams_job(
            cx,
            move |b| b.with(&team, |t, store, by, now| t.add_person(store, p, by, now)),
            |ws, done, cx| match done {
                Ok(()) => {
                    ws.teams_page.ask = None;
                    ws.teams_clear_inputs(cx);
                    ws.teams_say(tr!("The list of people was changed."), false, cx);
                }
                Err(e) => ws.teams_say(e, true, cx),
            },
        );
    }

    /// Takes somebody off and signs again what this person has opened and uses as they left it (reviews S3, R2 N3).
    fn teams_off(&mut self, team: &str, key: Key, cx: &mut Context<Self>) {
        self.teams_page.ask = None;
        let team = team.to_owned();
        let sessions = self.saved_entries().to_vec();
        self.teams_job(
            cx,
            move |b| {
                let mut signed = 0;
                b.with(&team, |t, store, by, now| {
                    t.remove_person(store, &key, by, now)?;
                    for s in t.signed_by(|k| *k == key, &sessions) {
                        let again = Item::Again(s.id);
                        if s.again && t.publish(store, &again, &sessions, by, now).is_ok() {
                            signed += 1;
                        }
                    }
                    Ok(())
                })?;
                Ok(signed)
            },
            |ws, done: Result<usize, String>, cx| match done {
                Ok(n) => {
                    let mut text = String::from(tr!("The list of people was changed."));
                    if n > 0 {
                        text.push(' ');
                        text += &trn!(
                            n = n,
                            one = "{n} session of theirs that you have was signed again by you.",
                            other =
                                "{n} sessions of theirs that you have were signed again by you."
                        );
                    }
                    ws.teams_say(text, false, cx);
                }
                Err(e) => ws.teams_say(e, true, cx),
            },
        );
    }

    fn teams_restore_list(&mut self, team: &str, cx: &mut Context<Self>) {
        let team = team.to_owned();
        self.teams_job(
            cx,
            move |b| b.with(&team, |t, store, by, now| t.restore_list(store, by, now)),
            |ws, done, cx| match done {
                Ok(()) => {
                    ws.teams_say(tr!("The list of people is in the folder again."), false, cx)
                }
                Err(e) => ws.teams_say(e, true, cx),
            },
        );
    }

    // --- Publishing ---

    pub(super) fn teams_publish(
        &mut self,
        team: &str,
        entries: &[String],
        real: bool,
        cx: &mut Context<Self>,
    ) {
        let facts = self.teams_facts();
        let Some(one) = facts.get(team) else { return };
        let ticks = &self.teams_page.ticks;
        let what: Vec<(Entry, Offer, bool)> = (one.offers.iter())
            .filter(|o| entries.contains(&o.entry))
            .filter_map(|o| {
                let e = self.entry_by_id(&o.entry)?.clone();
                let o = ticked(o.clone(), &e, |t| ticks.contains(&(e.id.clone(), t)));
                Some((e, o, real))
            })
            .collect();
        self.teams_page.notice = None;
        let (id, to) = (team.to_owned(), team.to_owned());
        let sessions = self.saved_entries().to_vec();
        self.teams_job(
            cx,
            move |b| publish_all(b, &to, what, &sessions),
            move |ws, done, cx| match done {
                Ok(p) => ws.teams_published(&id, p, cx),
                Err(e) => ws.teams_say(e, true, cx),
            },
        );
    }

    fn teams_published(&mut self, team: &str, p: Published, cx: &mut Context<Self>) {
        for (e, _) in &p.done {
            self.teams_page.ticks.retain(|(id, _)| id != e);
            self.teams_page.real.remove(e);
        }
        let mut text = Vec::new();
        if !p.done.is_empty() {
            text.push(trn!(
                n = p.done.len(),
                one = "{n} session was published.",
                other = "{n} sessions were published."
            ));
            let done = self.teams_write(cx, |ctx, next| {
                let mut list = ctx.sessions.to_vec();
                for (entry, id) in &p.done {
                    let now = Ctx {
                        sessions: &list,
                        ..*ctx
                    };
                    let ch = next.published(team, id, entry, &now);
                    ch.apply(&mut list).map_err(|_| teams_run::stale())?;
                }
                Ok(list)
            });
            // They are in the folder; the next look finds them by name and place.
            if let Err(e) = done {
                text.push(e);
            }
        }
        let bad = !p.failed.is_empty() || !p.real.is_empty();
        text.extend(
            (p.failed.iter().take(5)).map(|(n, why)| format!("\u{201c}{n}\u{201d}: {why}")),
        );
        self.teams_page.real.extend(p.real);
        if !text.is_empty() {
            self.teams_page.say(text.join(" "), bad);
        }
        cx.notify();
    }

    /// "Publish my version again", "Sign it myself", or a removal for everybody.
    pub(super) fn teams_write_one(&mut self, team: &str, item: Item, cx: &mut Context<Self>) {
        if matches!(self.teams_page.ask, Some(Ask::Drop(_))) {
            self.teams_page.ask = None;
        }
        let team = team.to_owned();
        let sessions = self.saved_entries().to_vec();
        self.teams_job(
            cx,
            move |b| {
                b.with(&team, |t, store, by, now| {
                    t.publish(store, &item, &sessions, by, now).map(drop)
                })
            },
            |ws, done, cx| match done {
                Ok(()) => ws.teams_say(tr!("Written into the team's folder."), false, cx),
                Err(e) => ws.teams_say(e, true, cx),
            },
        );
    }

    // --- Drawing ---

    fn teams_facts(&self) -> Rc<Facts> {
        let store = self.store.as_ref().map_or(0, |s| s.revision());
        let epoch = self.teams.epoch();
        let mut kept = self.teams_page.facts.borrow_mut();
        if let Some((s, e, f)) = kept.as_ref()
            && (*s, *e) == (store, epoch)
        {
            return f.clone();
        }
        let tunnels = (Disk::here().and_then(|d| d.tunnels())).unwrap_or_default();
        let labels = myxterm_sessions::env_labels::installed();
        let ctx = Ctx {
            sessions: self.saved_entries(),
            labels: &labels,
            tunnels: &tunnels,
            now: 0,
        };
        let facts: Facts = (self.teams.state.teams.iter())
            .map(|t| (t.id.clone(), facts_of(&self.teams.state, t, &ctx)))
            .collect();
        let facts = Rc::new(facts);
        *kept = Some((store, epoch, facts.clone()));
        facts
    }

    /// The right side of the settings row.
    pub(super) fn teams_status(&self) -> String {
        if unavailable().is_none() && self.teams.broken().is_some() {
            return tr!(ctx = "setting value", "Can't be read").into();
        }
        if unavailable().is_some() || self.teams.state.teams.is_empty() {
            return tr!(ctx = "setting value", "Off").into();
        }
        match self.teams_waiting() {
            0 => trn!(
                n = self.teams.state.teams.len(),
                one = "{n} team",
                other = "{n} teams"
            ),
            n => trn!(n = n, one = "{n} to review", other = "{n} to review"),
        }
    }

    /// A quiet segment of the status bar: something waits. Never a dialog.
    pub(super) fn teams_indicator(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let n = self.teams_waiting();
        if n == 0 {
            return None;
        }
        Some(
            focusable_flat(div().id("teams-indicator"))
                .debug_selector(|| "teams-indicator".into())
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
                .tooltip(crate::files_panel::tip(tr!("Open Settings > Teams"), &[]))
                .on_click(cx.listener(|ws, _, window, cx| {
                    ws.open_settings(window, cx);
                    ws.show_settings_section("Teams", cx); // l10n: not-ui key
                }))
                .child(trn!(
                    n = n,
                    one = "Teams: {n} to review",
                    other = "Teams: {n} to review"
                ))
                .into_any_element(),
        )
    }

    fn teams_button(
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
    pub(super) fn teams_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut card = div()
            .debug_selector(|| "teams-card".into())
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
        if let Some((text, bad)) = &self.teams_page.notice {
            let col = if *bad { color::WARN } else { color::TEXT };
            card = card.child(
                line()
                    .debug_selector(|| "teams-notice".into())
                    .child(words(text.clone(), col)),
            );
        }
        if let Some(why) = self.teams.broken() {
            return card
                .child(
                    line()
                        .debug_selector(|| "teams-broken".into())
                        .border_b_0()
                        .child(words(why.to_owned(), color::WARN)),
                )
                .into_any_element();
        }
        if self.teams.writing {
            card = card.child(line().child(words(
                tr!(ctx = "team folder", "Working\u{2026}"),
                color::TEXT_SECONDARY,
            )));
        }
        let facts = self.teams_facts();
        let teams = &self.teams.state.teams;
        let empty = One::default();
        for t in teams {
            let one = facts.get(&t.id).unwrap_or(&empty);
            let open = teams.len() == 1 || self.teams_page.team.as_ref() == Some(&t.id);
            card = card.child(self.team_head(t, one, open, cx));
            if open {
                card = card.children(self.team_body(t, one, cx));
            }
        }
        card.children(self.teams_setup(cx)).into_any_element()
    }

    fn teams_field(&self, f: impl Fn(&Inputs) -> &Entity<TextInput>) -> gpui::Div {
        div()
            .w(px(360.0))
            .max_w_full()
            .children(self.teams_page.inputs.as_ref().map(|i| f(i).clone()))
    }

    fn teams_setup(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let cancel = |ws: &Self, cx: &mut Context<Self>| {
            ws.teams_button(
                "teams-cancel",
                tr!(button, ctx = "session tree", "Cancel"),
                ButtonKind::Ghost,
                cx,
                |ws, cx| {
                    ws.teams_page.seq += 1;
                    ws.teams_page.setup = Setup::No;
                    ws.teams_page.also.clear();
                    ws.teams_clear_inputs(cx);
                    cx.notify();
                },
            )
        };
        match &self.teams_page.setup {
            Setup::No => {
                if self.teams.state.teams.is_empty() {
                    out.push(
                        line()
                            .child(words(
                                tr!("One list of servers for the whole team, in a folder that the team already has: a network share, Nextcloud, Dropbox or a git checkout. Everybody signs in with their own password or key. No account, and no server of ours."),
                                color::TEXT,
                            ))
                            .child(small(tr!(
                                safety,
                                "Whoever can open the folder can read the names and addresses in it, so don't use a public place. Never shared: passwords, keys, one-time codes, commands, port forwards. A session that the team moves to another host asks you before it connects."
                            )))
                            .into_any_element(),
                    );
                }
                out.push(
                    line()
                        .border_b_0()
                        .child(self.teams_button(
                            "teams-join",
                            tr!("Join a team\u{2026}"),
                            ButtonKind::Secondary,
                            cx,
                            |ws, cx| ws.teams_choose(Pick::Join, cx),
                        ))
                        .child(self.teams_button(
                            "teams-new",
                            tr!("Make a team\u{2026}"),
                            ButtonKind::Secondary,
                            cx,
                            |ws, cx| ws.teams_choose(Pick::New, cx),
                        ))
                        .into_any_element(),
                );
            }
            Setup::Wait => out.push(
                line()
                    .border_b_0()
                    .child(words(
                        tr!(ctx = "team folder", "Working\u{2026}"),
                        color::TEXT_SECONDARY,
                    ))
                    .into_any_element(),
            ),
            Setup::Join { dir, team } => {
                let owners: Vec<String> = (team.people.iter())
                    .filter(|p| p.role == Role::Owner)
                    .map(|p| say::plain(&p.name))
                    .collect();
                out.push(
                    line()
                        .debug_selector(|| "teams-found".into())
                        .child(words(
                            tr!(
                                "The team \u{201c}{team}\u{201d} is in this folder. Its owners: {people}.",
                                team = say::plain(&team.name),
                                people = owners.join(", ")
                            ),
                            color::TEXT,
                        ))
                        .child(small(tr!(ctx = "team folder", "Folder: {folder}", folder = say::folder(dir))))
                        .into_any_element(),
                );
                out.push(
                    line()
                        .child(self.teams_field(|i| &i.line))
                        .child(small(tr!(
                            safety,
                            "The invitation that an owner sent you, or the team's code as an owner reads it to you. Without it anybody could have made this team; you can also compare the code later."
                        )))
                        .into_any_element(),
                );
                out.push(
                    line()
                        .child(self.teams_field(|i| &i.user))
                        .child(small(tr!(
                            "Used for hosts where the team gives no user name. It stays on this computer."
                        )))
                        .into_any_element(),
                );
                out.push(
                    line()
                        .border_b_0()
                        .child(self.teams_button(
                            "teams-join-now",
                            tr!(button, ctx = "team", "Join"),
                            ButtonKind::Primary,
                            cx,
                            |ws, cx| ws.teams_join(cx),
                        ))
                        .child(cancel(self, cx))
                        .into_any_element(),
                );
            }
            Setup::New { dir, there } => {
                let mut head = line()
                    .child(words(
                        tr!("A new team in {folder}.", folder = say::folder(dir)),
                        color::TEXT,
                    ))
                    .child(small(tr!(
                        safety,
                        "Whoever can open this folder can read the names and addresses in it."
                    )));
                if let Some(name) = there {
                    head = head.child(words(
                        tr!(
                            safety,
                            "The team \u{201c}{team}\u{201d} is here already. Make a new one only when nobody has an owner's key any more: everybody has to join again.",
                            team = say::plain(name)
                        ),
                        color::WARN,
                    ));
                }
                out.push(head.into_any_element());
                if there.is_some() {
                    out.extend(self.teams_old_rows(dir, cx));
                }
                out.push(
                    line()
                        .child(self.teams_field(|i| &i.name))
                        .child(self.teams_field(|i| &i.mine))
                        .into_any_element(),
                );
                out.push(
                    line()
                        .border_b_0()
                        .child(self.teams_button(
                            "teams-make",
                            tr!(button, "Make the team"),
                            ButtonKind::Primary,
                            cx,
                            |ws, cx| ws.teams_found(cx),
                        ))
                        .child(cancel(self, cx))
                        .into_any_element(),
                );
            }
        }
        out
    }

    /// What becomes of the sessions when the team is made again.
    fn teams_old_rows(&self, dir: &str, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let (mine, rest) = self.teams_old(dir);
        if !mine.is_empty() {
            out.push(
                line()
                    .child(small(trn!(
                        n = mine.len(),
                        one = "{n} session that you use goes into the new team, signed by you.",
                        other = "{n} sessions that you use go into the new team, signed by you."
                    )))
                    .into_any_element(),
            );
        }
        if rest.is_empty() {
            return out;
        }
        out.push(
            line()
                .debug_selector(|| "teams-old-rest".into())
                .child(words(
                    tr!(
                        safety,
                        "These you have never opened here, or you go elsewhere with them. They stay out of the new team unless you tick them; then everybody sees your name under them."
                    ),
                    color::WARN,
                ))
                .into_any_element(),
        );
        let old = self.teams.state.teams.iter().find(|t| t.folder == dir);
        let (shown, more) = self.teams_cut(&rest);
        for (i, s) in shown.iter().enumerate() {
            let id = s.id.clone();
            out.push(
                line()
                    .child(
                        div()
                            .min_w_0()
                            .text_color(c(color::TEXT))
                            .font_weight(FontWeight::MEDIUM)
                            .child(say::plain(&s.name)),
                    )
                    .child(
                        crate::nettools_view::check_box(
                            gpui::SharedString::from(format!("teams-also-{i}")),
                            self.teams_page.also.contains(&s.id),
                            tr!("Put it into the new team"),
                        )
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            let a = &mut ws.teams_page.also;
                            if !a.remove(&id) {
                                a.insert(id.clone());
                            }
                            cx.notify();
                        })),
                    )
                    .child(words(say::place(&s.place), color::TEXT).font_family(theme::MONO_FONT))
                    .children(old.map(|t| small(signer(t, &s.by))))
                    .into_any_element(),
            );
        }
        out.extend(self.teams_more(more, cx));
        out
    }

    /// Sessions that this person hasn't opened or doesn't follow: each is looked at before it gets their signature.
    fn team_signed_rows(
        &self,
        t: &Team,
        all: &[&Signed],
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let (shown, more) = self.teams_cut(all);
        for (i, s) in shown.iter().enumerate() {
            let sign = Item::Sign {
                id: s.id.clone(),
                seen: s.hash.clone(),
            };
            let (a, b) = (
                (t.id.clone(), sign),
                (t.id.clone(), Item::Remove(s.id.clone())),
            );
            out.push(
                line()
                    .debug_selector(move || format!("team-signed-{i}"))
                    .child(
                        div()
                            .min_w_0()
                            .text_color(c(color::TEXT))
                            .font_weight(FontWeight::MEDIUM)
                            .child(say::plain(&s.name)),
                    )
                    .child(small(signer(t, &s.by)))
                    .child(words(say::place(&s.place), color::TEXT).font_family(theme::MONO_FONT))
                    .child(self.teams_button(
                        format!("team-unsign-{i}"),
                        tr!(button, "Remove it for everybody"),
                        ButtonKind::Ghost,
                        cx,
                        move |ws, cx| ws.teams_write_one(&b.0, b.1.clone(), cx),
                    ))
                    .child(self.teams_button(
                        format!("team-sign-{i}"),
                        tr!(button, "Sign it myself"),
                        ButtonKind::Ghost,
                        cx,
                        move |ws, cx| ws.teams_write_one(&a.0, a.1.clone(), cx),
                    ))
                    .into_any_element(),
            );
        }
        out.extend(self.teams_more(more, cx));
        out
    }

    fn team_head(&self, t: &Team, one: &One, open: bool, cx: &mut Context<Self>) -> gpui::Div {
        let id = t.id.clone();
        let trouble = self.teams.trouble.get(&t.id);
        let (state, col) = match (trouble, self.teams.at.get(&t.id)) {
            (Some(e), _) => (
                tr!(
                    "Its folder can't be read now: {error}. Your sessions are untouched.",
                    error = say::plain(e)
                ),
                color::WARN,
            ),
            (None, Some(at)) => (
                tr!(
                    "Looked at {date}. Last change from the team: {when}.",
                    date = backup_page::when(*at),
                    when = teams_ask::days_ago(t.moved, *at)
                ),
                color::TEXT_SECONDARY,
            ),
            (None, None) => (tr!("Not looked at yet.").into(), color::TEXT_SECONDARY),
        };
        let count = trn!(
            n = one.here,
            one = "{n} session here",
            other = "{n} sessions here"
        );
        let mut row = line()
            .debug_selector(|| "team-head".into())
            .child(
                div()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(say::plain(&t.name)),
            )
            .child(small(count));
        if let Some(r) = t.role() {
            row = row.child(small(say::role(r)));
        }
        if self.teams.state.teams.len() > 1 {
            let to = (!open).then(|| id.clone());
            let label = if open {
                tr!(button, ctx = "team's details", "Close")
            } else {
                tr!(button, ctx = "team's details", "Open")
            };
            row = row.child(self.teams_button(
                format!("team-open-{}", say::plain(&t.root)),
                label,
                ButtonKind::Ghost,
                cx,
                move |ws, cx| {
                    ws.teams_page.team.clone_from(&to);
                    cx.notify();
                },
            ));
        }
        if open {
            row = row.child(self.teams_button(
                "team-look",
                tr!("Look now"),
                ButtonKind::Secondary,
                cx,
                |ws, cx| {
                    ws.teams_page.notice = None;
                    ws.teams_look(true, cx);
                },
            ));
            if trouble.is_some() {
                row = row.child(self.teams_button(
                    "team-again",
                    tr!(ctx = "sync", "Choose folder…"),
                    ButtonKind::Ghost,
                    cx,
                    move |ws, cx| ws.teams_choose(Pick::Moved(id.clone()), cx),
                ));
            }
        }
        row.child(words(state, col)).when(open, |d| {
            d.child(small(tr!(
                ctx = "team folder",
                "Folder: {folder}",
                folder = say::folder(&t.folder)
            )))
        })
    }

    fn team_body(&self, t: &Team, one: &One, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        if !t.checked {
            let id = t.id.clone();
            out.push(
                line()
                    .debug_selector(|| "team-unchecked".into())
                    .child(words(
                        tr!(
                            safety,
                            "Nobody has compared this team's code yet. Ask an owner to read theirs to you, and type it here; or paste the invitation. AI agents get none of its sessions until then."
                        ),
                        color::WARN,
                    ))
                    .child(self.teams_field(|i| &i.line))
                    .child(self.teams_button(
                        "team-check",
                        tr!(button, "Compare"),
                        ButtonKind::Secondary,
                        cx,
                        move |ws, cx| ws.teams_check(&id, cx),
                    ))
                    .into_any_element(),
            );
        }
        out.extend(self.team_list_state(t, cx));
        out.extend(self.team_waiting_rows(t, one, cx));
        out.extend(self.team_own_rows(t, one, cx));
        if t.role().is_some() {
            out.extend(self.team_offers(t, one, cx));
        }
        out.extend(self.team_people(t, one, cx));
        out.push(self.team_end(t, cx));
        out
    }

    /// How the list of people and the files in the folder stand.
    fn team_list_state(&self, t: &Team, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let owner = t.role() == Some(Role::Owner);
        let (text, back) = match &t.found.lists {
            Lists::Fine => (None, false),
            Lists::Missing => (
                Some(tr!(safety, "The team's list of people is gone from the folder. The one this computer knows still holds.").to_owned()),
                true,
            ),
            Lists::Damaged => (
                Some(tr!(safety, "The team's list of people in the folder is damaged or not properly signed. The one this computer knows still holds.").into()),
                true,
            ),
            Lists::Older => (
                Some(tr!(safety, "The folder has an older list of people than this computer has seen. The newer one still holds.").into()),
                true,
            ),
            Lists::Newer => (
                Some(tr!("The team's list of people was written by a newer MyXterm. Update this one.").into()),
                false,
            ),
            // Putting one's own back doesn't take the other file away.
            Lists::Two(files) => (
                Some(tr!(
                    safety,
                    "There are lists of people in the folder that don't follow from each other: {files}. Nothing is taken from them; an owner deletes the wrong one.",
                    files = say::files(files)
                )),
                false,
            ),
            Lists::OtherTeam(_) => (
                Some(tr!(safety, "Another team is in this folder now. If your team was made again, join it with the new invitation: your sessions and what you added stay.").into()),
                false,
            ),
            Lists::Ask(o) => {
                let id = t.id.clone();
                let hash = o.hash.clone();
                let mut row = line()
                    .debug_selector(|| "team-owners".into())
                    .child(words(
                        tr!(
                            safety,
                            "The owners of this team are to change. Ask an owner you know before you agree, and compare the codes: whoever wrote the list chose the names in it."
                        ),
                        color::WARN,
                    ))
                    .children(
                        (o.changes.iter()).map(|x| words(say::owner_change(x), color::WARN)),
                    )
                    .child(words(owners_by(o.by.as_ref()), color::TEXT))
                    .child(small(tr!(
                        "The new list: {people}.",
                        people = names(&o.people)
                    )));
                if o.split {
                    row = row.child(words(
                        tr!(
                            safety,
                            "This list doesn't go on from the one you have: it was signed beside it."
                        ),
                        color::WARN,
                    ));
                }
                out.push(
                    row.child(self.teams_button(
                        "team-agree",
                        tr!(button, "I asked them. Agree"),
                        ButtonKind::Secondary,
                        cx,
                        move |ws, cx| {
                            let yes = Some((id.clone(), hash.clone()));
                            ws.teams_look_with(true, yes, cx);
                        },
                    ))
                    .into_any_element(),
                );
                (None, false)
            }
        };
        if let Some(text) = text {
            let mut row = line()
                .debug_selector(|| "team-list-state".into())
                .child(words(text, color::WARN));
            if back && owner {
                let id = t.id.clone();
                row = row.child(self.teams_button(
                    "team-list-back",
                    tr!(button, "Put my list back"),
                    ButtonKind::Secondary,
                    cx,
                    move |ws, cx| ws.teams_restore_list(&id, cx),
                ));
            }
            out.push(row.into_any_element());
        }
        if !t.found.strays.is_empty() {
            out.push(
                line()
                    .debug_selector(|| "team-strays".into())
                    .child(words(
                        tr!(
                            safety,
                            "Another list of people is in the folder that doesn't go on from yours. It isn't used; an owner can delete it: {files}.",
                            files = say::files(&t.found.strays)
                        ),
                        color::WARN,
                    ))
                    .into_any_element(),
            );
        }
        if owner && t.lists_left() <= FEW_LISTS {
            out.push(
                line()
                    .debug_selector(|| "team-lists-left".into())
                    .child(words(
                        tr!(
                            "The list of people has changed very often: it can change {n} more times, the last ones only to take somebody off. After that the team has to be made again.",
                            n = t.lists_left()
                        ),
                        color::WARN,
                    ))
                    .into_any_element(),
            );
        }
        let mut lines: Vec<String> = (t.found.bad.iter())
            .map(|(why, n)| say::bad_file(*why, *n))
            .collect();
        if t.found.too_many {
            lines.push(
                tr!("There are more files in the folder than MyXterm looks at. Some sessions may be missing.")
                    .into(),
            );
        }
        if t.found.rest {
            lines.push(tr!("Not everything was read yet; the next look goes on.").into());
        }
        if !lines.is_empty() {
            out.push(
                line()
                    .debug_selector(|| "team-files".into())
                    .children(lines.into_iter().map(|l| words(l, color::TEXT_SECONDARY)))
                    .into_any_element(),
            );
        }
        out
    }

    fn team_waiting_rows(
        &self,
        t: &Team,
        one: &One,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        // Only those that wait for nothing but their number can be answered together: a place is looked at one by one.
        let many: Vec<_> = (one.waiting.iter())
            .filter(|w| w.reasons == [Reason::Many] && w.doc.body.is_some())
            .map(|w| {
                let hash = Some(w.doc.hash.clone());
                (t.id.clone(), w.id.clone(), Choice::Take, hash)
            })
            .collect();
        if many.len() > 1 {
            out.push(
                line()
                    .child(words(
                        trn!(
                            n = many.len(),
                            one = "{n} new session came at once.",
                            other = "{n} new sessions came at once."
                        ),
                        color::TEXT,
                    ))
                    .child(self.teams_button(
                        "team-take-all",
                        tr!(button, "Take them all"),
                        ButtonKind::Secondary,
                        cx,
                        move |ws, cx| ws.teams_answer(&many, cx),
                    ))
                    .into_any_element(),
            );
        }
        let (shown, more) = self.teams_cut(&one.waiting);
        for (i, w) in shown.iter().enumerate() {
            out.push(self.team_waiting_row(t, i, w, cx));
        }
        out.extend(self.teams_more(more, cx));
        out
    }

    fn team_waiting_row(
        &self,
        t: &Team,
        i: usize,
        w: &Waiting,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let name = say::plain(&w.doc.name);
        let title = match (&w.entry, &w.doc.body) {
            (_, None) => tr!("The team has removed \u{201c}{name}\u{201d}.", name = name),
            (None, _) => tr!("New: \u{201c}{name}\u{201d}", name = name),
            (Some(_), _) => tr!("Changed: \u{201c}{name}\u{201d}", name = name),
        };
        let by = t.person(&w.doc.by).map(say::plain).unwrap_or_default();
        let mut row = line()
            .debug_selector(move || format!("team-wait-{i}"))
            .child(
                div()
                    .min_w_0()
                    .text_color(c(color::TEXT))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(small(tr!("Signed by {person}.", person = by)));
        let place = match (&w.old, &w.new) {
            (Some(a), Some(b)) if a != b => format!("{} \u{2192} {}", say::place(a), say::place(b)),
            (_, Some(p)) | (Some(p), None) => say::place(p),
            (None, None) => String::new(),
        };
        if !place.is_empty() {
            row = row.child(words(place, color::TEXT).font_family(theme::MONO_FONT));
        }
        if let (Some(b), Some(base)) = (
            &w.doc.body,
            t.sessions.get(&w.id).and_then(|h| h.base.as_ref()),
        ) && b.user != base.user
        {
            let dash = || "\u{2013}".to_owned();
            let of = |u: &Option<String>| u.as_deref().map_or_else(dash, say::plain);
            row = row.child(words(
                tr!(
                    "User: {old} \u{2192} {new}",
                    old = of(&base.user),
                    new = of(&b.user)
                ),
                color::TEXT,
            ));
        }
        if w.new.as_ref().is_some_and(say::open_to_all) {
            row = row.child(words(
                tr!(
                    safety,
                    "This connection isn't encrypted: what you type there can be read on the way."
                ),
                color::WARN,
            ));
        }
        for r in &w.reasons {
            row = row.child(words(say::reason(r), color::WARN));
        }
        if !w.off.is_empty() {
            let what: Vec<String> = w.off.iter().map(add_text).collect();
            row = row.child(small(tr!(
                safety,
                "With the new place this goes off here: {what}.",
                what = what.join(", ")
            )));
        }
        let button = |ws: &Self, id: &str, label: &'static str, choice, cx: &mut Context<Self>| {
            let what = [(t.id.clone(), w.id.clone(), choice, Some(w.doc.hash.clone()))];
            ws.teams_button(
                format!("team-{id}-{i}"),
                label,
                if choice == Choice::Take {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Ghost
                },
                cx,
                move |ws, cx| ws.teams_answer(&what, cx),
            )
        };
        let (take, keep) = match (&w.entry, &w.doc.body) {
            (_, None) => (
                tr!(button, "Remove it here"),
                tr!(button, "Keep it as my own"),
            ),
            (None, _) => (tr!(button, "Take it"), tr!(button, "Leave it out here")),
            (Some(_), _) => (
                tr!(button, "Take the team's"),
                tr!(button, ctx = "team folder", "Keep mine"),
            ),
        };
        let other = if w.entry.is_none() && w.doc.body.is_some() {
            Choice::LeaveOut
        } else {
            Choice::Keep
        };
        row.child(button(self, "take", take, Choice::Take, cx))
            .child(button(self, "keep", keep, other, cx))
            .into_any_element()
    }

    /// What is this person's own part.
    fn team_own_rows(&self, t: &Team, one: &One, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let editor = t.role().is_some();
        let act = |ws: &Self,
                   id: String,
                   label: &'static str,
                   of: &str,
                   choice,
                   cx: &mut Context<Self>| {
            let what = [(t.id.clone(), of.to_owned(), choice, None)];
            ws.teams_button(id, label, ButtonKind::Ghost, cx, move |ws, cx| {
                ws.teams_answer(&what, cx)
            })
        };
        let (shown, more) = self.teams_cut(&one.off);
        for (i, o) in shown.iter().enumerate() {
            let id = &o.id;
            out.push(
                line()
                    .debug_selector(move || format!("team-went-off-{i}"))
                    .child(words(
                        tr!(
                            safety,
                            "\u{201c}{name}\u{201d} leads to a new place, so this went off: {what}. Put back on, it is for {place}.",
                            name = o.name,
                            what = o.what,
                            place = o.place
                        ),
                        color::TEXT,
                    ))
                    .child(act(
                        self,
                        format!("team-back-{i}"),
                        tr!(button, "Put it back on"),
                        id,
                        Choice::PutBack,
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        out.extend(self.teams_more(more, cx));
        let (shown, more) = self.teams_cut(&one.differs);
        for (i, d) in shown.iter().enumerate() {
            let row = line().child(words(
                tr!(
                    "\u{201c}{name}\u{201d} differs from the team: {fields}.",
                    name = d.name,
                    fields = d.fields
                ),
                color::TEXT_SECONDARY,
            ));
            let button_id = format!("team-theirs-{i}");
            let Some(place) = &d.place else {
                let button = tr!(button, "Use the team's");
                // Refused before, or another environment: never with the first click (review R3 S1).
                if let Some((hash, sides)) = &d.first {
                    let ask = Ask::Theirs(d.id.clone(), hash.clone());
                    let shown = self.teams_page.ask.as_ref() == Some(&ask);
                    let mut row = row;
                    if shown {
                        for s in sides {
                            row = row.child(words(s.clone(), color::WARN));
                        }
                        let seen = Some(hash.clone());
                        let what = [(t.id.clone(), d.id.clone(), Choice::Team, seen)];
                        let id = format!("team-theirs-yes-{i}");
                        row = row.child(self.teams_button(
                            id,
                            button,
                            ButtonKind::Ghost,
                            cx,
                            move |ws, cx| {
                                ws.teams_page.ask = None;
                                ws.teams_answer(&what, cx);
                            },
                        ));
                    } else {
                        let button = tr!(button, "Use the team's\u{2026}");
                        row = row.child(self.teams_button(
                            button_id,
                            button,
                            ButtonKind::Ghost,
                            cx,
                            move |ws, cx| {
                                ws.teams_page.ask = Some(ask.clone());
                                cx.notify();
                            },
                        ));
                    }
                    out.push(row.into_any_element());
                    continue;
                }
                out.push(
                    row.child(act(self, button_id, button, &d.id, Choice::Team, cx))
                        .into_any_element(),
                );
                continue;
            };
            // It would lead elsewhere, perhaps where the person has refused to go: that is a question (review R2 N5).
            let entry = d.entry.clone();
            let selector = button_id.clone();
            out.push(
                row.child(small(tr!("The team says {place}.", place = place)))
                    .child(
                        Self::button_kind(
                            gpui::SharedString::from(button_id),
                            "",
                            tr!(button, "Use the team's\u{2026}"),
                            ButtonKind::Ghost,
                        )
                        .debug_selector(move || selector)
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.teams_page.notice = None;
                            ws.team_theirs(&entry, window, cx);
                        })),
                    )
                    .into_any_element(),
            );
        }
        out.extend(self.teams_more(more, cx));
        let (shown, more) = self.teams_cut(&one.hidden);
        for (i, (id, name)) in shown.iter().enumerate() {
            let ask = Ask::Drop(id.clone());
            let mut row = line()
                .child(words(
                    tr!(
                        "\u{201c}{name}\u{201d} is in the team, but not here.",
                        name = name
                    ),
                    color::TEXT_SECONDARY,
                ))
                .child(act(
                    self,
                    format!("team-show-{i}"),
                    tr!(button, "Bring it here"),
                    id,
                    Choice::Show,
                    cx,
                ));
            if editor && self.teams_page.ask.as_ref() == Some(&ask) {
                let (team, id) = (t.id.clone(), id.clone());
                row = row
                    .child(words(
                        tr!(
                            safety,
                            "It goes away for everybody who hasn't added something to it."
                        ),
                        color::WARN,
                    ))
                    .child(self.teams_button(
                        "team-drop-yes",
                        tr!(button, "Remove it for everybody"),
                        ButtonKind::Danger,
                        cx,
                        move |ws, cx| ws.teams_write_one(&team, Item::Remove(id.clone()), cx),
                    ));
            } else if editor {
                row = row.child(self.teams_button(
                    format!("team-drop-{i}"),
                    tr!(button, "Remove from the team\u{2026}"),
                    ButtonKind::Ghost,
                    cx,
                    move |ws, cx| {
                        ws.teams_page.ask = Some(ask.clone());
                        cx.notify();
                    },
                ));
            }
            out.push(row.into_any_element());
        }
        out.extend(self.teams_more(more, cx));
        let (shown, more) = self.teams_cut(&one.files);
        for (i, (id, name, standing, again)) in shown.iter().enumerate() {
            let Some(text) = say::standing(*standing) else {
                continue;
            };
            let mut row = line()
                .debug_selector(move || format!("team-file-{i}"))
                .child(words(
                    format!("\u{201c}{name}\u{201d}: {text}"),
                    color::WARN,
                ));
            if editor && !again {
                row = row.child(small(tr!(
                    "Your MyXterm doesn't sign it again: you haven't opened it here, you have something of your own in it, or its new notes are unread."
                )));
            } else if editor {
                let (team, id) = (t.id.clone(), id.clone());
                row = row.child(self.teams_button(
                    format!("team-mine-{i}"),
                    tr!(button, "Publish my version again"),
                    ButtonKind::Ghost,
                    cx,
                    move |ws, cx| ws.teams_write_one(&team, Item::Again(id.clone()), cx),
                ));
            }
            out.push(row.into_any_element());
        }
        out.extend(self.teams_more(more, cx));
        out
    }

    fn team_offers(&self, t: &Team, one: &One, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        if one.offers.is_empty() {
            return vec![
                line()
                    .child(small(tr!(
                        "Everything in the folder \u{201c}{folder}\u{201d} is with the team. Put sessions into it to share them; nothing goes out before you press Publish.",
                        folder = say::plain(&t.root)
                    )))
                    .into_any_element(),
            ];
        }
        let fit: Vec<String> = (one.offers.iter())
            .filter(|o| o.new.is_ok())
            .map(|o| o.entry.clone())
            .collect();
        let mut head = line().child(words(
            trn!(
                n = one.offers.len(),
                one = "{n} session here isn't with the team as it is.",
                other = "{n} sessions here aren't with the team as they are."
            ),
            color::TEXT,
        ));
        if fit.len() > 1 {
            let (team, all) = (t.id.clone(), fit);
            head = head.child(self.teams_button(
                "team-publish-all",
                tr!(button, "Publish all {n}", n = all.len()),
                ButtonKind::Secondary,
                cx,
                move |ws, cx| ws.teams_publish(&team, &all, false, cx),
            ));
        }
        out.push(head.into_any_element());
        let (shown, more) = self.teams_cut(&one.offers);
        for (i, o) in shown.iter().enumerate() {
            out.push(self.team_offer_row(t, i, o, cx));
        }
        out.extend(self.teams_more(more, cx));
        out
    }

    fn team_offer_row(
        &self,
        t: &Team,
        i: usize,
        o: &Offer,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let name = say::plain(&o.name);
        let title = match &o.id {
            None => tr!("New for the team: \u{201c}{name}\u{201d}", name = name),
            Some(_) => tr!(
                "\u{201c}{name}\u{201d}: {fields}",
                name = name,
                fields = say::fields(&o.fields)
            ),
        };
        let mut row = line()
            .debug_selector(move || format!("team-offer-{i}"))
            .child(words(title, color::TEXT));
        let new = match &o.new {
            Err(u) => {
                return row.child(small(say::unfit_text(*u))).into_any_element();
            }
            Ok(new) => new,
        };
        let place = Place::shared(new);
        let old = o.old.as_ref().map(Place::shared).filter(|p| *p != place);
        let place = match old {
            Some(old) => format!("{} \u{2192} {}", say::place(&old), say::place(&place)),
            None => say::place(&place),
        };
        row = row.child(words(place, color::TEXT_SECONDARY).font_family(theme::MONO_FONT));
        let entry = self.entry_by_id(&o.entry);
        let has = |t: Tick| match (t, entry) {
            (_, None) => false,
            (Tick::User, Some(e)) => e.user.as_ref().is_some_and(|u| !u.is_empty()),
            (Tick::Notes, Some(e)) => e.notes.as_ref().is_some_and(|n| !n.trim().is_empty()),
            (Tick::Query, Some(e)) => new.url.is_some() && e.web.url.contains(['?', '#']),
        };
        for (tick, id, label) in [
            (Tick::User, "user", tr!("Share the user name too")),
            (Tick::Notes, "notes", tr!("Share the notes too")),
            (
                Tick::Query,
                "query",
                tr!("Share what stands after ? in the address too"),
            ),
        ] {
            if !has(tick) {
                continue;
            }
            let secret = tick == Tick::Notes
                && entry
                    .and_then(|e| e.notes.as_deref())
                    .is_some_and(tells_a_secret);
            if secret {
                row = row.child(small(tr!(
                    safety,
                    "Its notes look as if they held a password, so they stay here."
                )));
                continue;
            }
            // The label says what is shared: names in the hops of a jump host never are.
            let hops = entry
                .and_then(|e| e.jump.as_deref())
                .is_some_and(|j| j.contains('@'));
            let label = if tick == Tick::User && hops {
                tr!("Share the user name too (not those for the jump hosts)")
            } else {
                label
            };
            let key = (o.entry.clone(), tick);
            let on = self.teams_page.ticks.contains(&key);
            row = row.child(
                crate::nettools_view::check_box(
                    gpui::SharedString::from(format!("team-tick-{id}-{i}")),
                    on,
                    label,
                )
                .debug_selector(move || format!("team-tick-{id}-{i}"))
                .on_click(cx.listener(move |ws, _, _, cx| {
                    let t = &mut ws.teams_page.ticks;
                    if !t.remove(&key) {
                        t.insert(key.clone());
                    }
                    cx.notify();
                })),
            );
        }
        let real = self.teams_page.real.get(&o.entry);
        if let Some(real) = real {
            for r in real {
                row = row.child(words(teams_config::words(r), color::WARN));
            }
            if real.iter().any(|r| r.to.through.is_some()) {
                return row
                    .child(small(tr!("The others don't have your ssh config. Write the way into the session as a jump host, then publish it.")))
                    .into_any_element();
            }
            row = row.child(small(tr!(
                "The others don't have your ssh config, so the name alone would lead them elsewhere."
            )));
        }
        let label = if real.is_some() {
            tr!(button, "Publish the real address")
        } else {
            tr!(button, "Publish")
        };
        let (team, what, real) = (t.id.clone(), [o.entry.clone()], real.is_some());
        row.child(self.teams_button(
            format!("team-publish-{i}"),
            label,
            ButtonKind::Secondary,
            cx,
            move |ws, cx| ws.teams_publish(&team, &what, real, cx),
        ))
        .into_any_element()
    }

    fn team_people(&self, t: &Team, one: &One, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        let owner = t.role() == Some(Role::Owner);
        for n in t.notes.iter().rev().take(3) {
            let mut text = Vec::new();
            let (by, date) = (say::plain(&n.by), backup_page::when(n.at));
            let list = |v: &[String]| {
                let v: Vec<String> = v.iter().map(|s| say::plain(s)).collect();
                v.join(", ")
            };
            if !n.added.is_empty() {
                text.push(tr!(
                    "{date}: {person} put {people} on the list.",
                    date = date,
                    person = by,
                    people = list(&n.added)
                ));
            }
            if !n.removed.is_empty() {
                text.push(tr!(
                    "{date}: {person} took {people} off the list.",
                    date = date,
                    person = by,
                    people = list(&n.removed)
                ));
            }
            out.push(line().child(small(text.join(" "))).into_any_element());
        }
        let mut off_rows = Vec::new();
        for (i, p) in t.people.iter().enumerate() {
            let me = t.me == Some(p.key);
            let mut row = line()
                .debug_selector(move || format!("team-person-{i}"))
                .child(
                    div()
                        .min_w_0()
                        .text_color(c(color::TEXT))
                        .child(say::plain(&p.name)),
                )
                .child(small(if me {
                    tr!("{role}, this computer", role = say::role(p.role))
                } else {
                    say::role(p.role).to_owned()
                }))
                .child(small(tr!("Key: {code}", code = p.key.code())));
            let ask = Ask::Off(p.key);
            if owner && !me && self.teams_page.ask.as_ref() == Some(&ask) {
                let (team, key) = (t.id.clone(), p.key);
                // First what they have signed, then the removal (review R2 N3).
                let (mine, rest): (Vec<_>, Vec<_>) =
                    (one.signed.iter().filter(|s| s.by == p.key)).partition(|s| s.again);
                if !mine.is_empty() {
                    row = row.child(small(trn!(
                        n = mine.len(),
                        one = "{n} session of theirs that you use will be signed again by you.",
                        other = "{n} sessions of theirs that you use will be signed again by you."
                    )));
                }
                if !rest.is_empty() {
                    row = row.child(words(
                        trn!(
                            safety,
                            n = rest.len(),
                            one = "{n} other session came from them. You have never opened it here, or you go elsewhere with it, so it isn't signed again: decide below.",
                            other = "{n} other sessions came from them. You have never opened them here, or you go elsewhere with them, so they aren't signed again: decide below, one by one."
                        ),
                        color::WARN,
                    ));
                    off_rows = self.team_signed_rows(t, &rest, cx);
                }
                row = row
                    .child(words(
                        tr!(
                            safety,
                            "Their changes don't count any more. What they know and what is on their computer stays with them; take away their access to the folder too."
                        ),
                        color::WARN,
                    ))
                    .child(self.teams_button(
                        "team-off-yes",
                        tr!(button, "Take them off the list"),
                        ButtonKind::Danger,
                        cx,
                        move |ws, cx| ws.teams_off(&team, key, cx),
                    ));
            } else if owner && !me {
                row = row.child(self.teams_button(
                    format!("team-off-{i}"),
                    tr!(button, "Take off\u{2026}"),
                    ButtonKind::Ghost,
                    cx,
                    move |ws, cx| {
                        ws.teams_page.ask = Some(ask.clone());
                        cx.notify();
                    },
                ));
            }
            out.push(row.into_any_element());
            out.append(&mut off_rows);
        }
        if owner {
            // Newest first: what came from somebody who has left and this person doesn't use (review S3).
            let left: Vec<&Signed> = one.signed.iter().filter(|s| !t.has(&s.by)).collect();
            if !left.is_empty() && !matches!(self.teams_page.ask, Some(Ask::Off(_))) {
                out.push(
                    line()
                        .debug_selector(|| "team-left".into())
                        .child(words(
                            trn!(
                                safety,
                                n = left.len(),
                                one = "{n} session was signed by somebody who isn't in the team any more. Newcomers don't get it.",
                                other = "{n} sessions were signed by people who aren't in the team any more. Newcomers don't get them."
                            ),
                            color::TEXT,
                        ))
                        .into_any_element(),
                );
                out.extend(self.team_signed_rows(t, &left, cx));
            }
            let owners = t.people.iter().filter(|p| p.role == Role::Owner).count();
            out.push(self.team_add_row(t, cx));
            if owners == 1 {
                out.push(
                    line()
                        .child(words(
                            tr!("The team has one owner. Add a second one, or your second computer: without an owner's key nobody can change the list of people any more."),
                            color::TEXT_SECONDARY,
                        ))
                        .into_any_element(),
                );
            }
        }
        out
    }

    /// Somebody new for the list: the line is pasted, then its name and key are compared, then it is signed (review R2 S6).
    fn team_add_row(&self, t: &Team, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(Ask::Add(name, key)) = &self.teams_page.ask else {
            return line()
                .child(self.teams_field(|i| &i.line))
                .child(small(tr!(
                    "To let somebody change the list of servers, paste the line that their MyXterm shows under \u{201c}I want to edit\u{201d}."
                )))
                .child(self.teams_button(
                    "team-add",
                    tr!(button, "Next"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| ws.teams_add_look(cx),
                ))
                .into_any_element();
        };
        let mut row = line().debug_selector(|| "team-add-who".into()).child(words(
            tr!(
                safety,
                "\u{201c}{person}\u{201d}, key {code}. They chose this name themselves: ask the person you know for the code of their key and compare it.",
                person = say::plain(name),
                code = key.code()
            ),
            color::WARN,
        ));
        for (id, label, role) in [
            (
                "team-add-editor",
                tr!(button, "Add as editor"),
                Role::Editor,
            ),
            ("team-add-owner", tr!(button, "Add as owner"), Role::Owner),
        ] {
            let team = t.id.clone();
            let p = Person {
                name: name.clone(),
                key: *key,
                role,
            };
            row = row.child(self.teams_button(
                id,
                label,
                ButtonKind::Secondary,
                cx,
                move |ws, cx| ws.teams_add(&team, p.clone(), cx),
            ));
        }
        row.child(self.teams_button(
            "team-add-no",
            tr!(button, ctx = "session tree", "Cancel"),
            ButtonKind::Ghost,
            cx,
            |ws, cx| {
                ws.teams_page.ask = None;
                ws.teams_clear_inputs(cx);
                cx.notify();
            },
        ))
        .into_any_element()
    }

    /// Invitation, "I want to edit" and leaving.
    fn team_end(&self, t: &Team, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut row = line().border_b_0();
        if let Some(invite) = t.invite().filter(|_| t.checked) {
            row = row
                .child(small(tr!("Code of the team: {code}", code = t.code())))
                .child(self.teams_button(
                    "team-invite",
                    tr!(button, "Copy the invitation"),
                    ButtonKind::Secondary,
                    cx,
                    move |ws, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(invite.clone()));
                        ws.teams_say(tr!("The invitation is on the clipboard. It holds no secret, but send it on a way you trust: a chat you already use, not a file in the folder."), false, cx);
                    },
                ));
        }
        if t.role().is_none() {
            let id = t.id.clone();
            row = row
                .child(self.teams_field(|i| &i.mine))
                .child(self.teams_button(
                    "team-edit",
                    tr!(button, "I want to edit"),
                    ButtonKind::Ghost,
                    cx,
                    move |ws, cx| ws.teams_want_to_edit(&id, cx),
                ));
            if let Some(mine) = &self.teams_page.mine {
                let copy = mine.clone();
                row = row
                    .child(
                        words(mine.clone(), color::TEXT)
                            .debug_selector(|| "team-my-line".into())
                            .font_family(theme::MONO_FONT),
                    )
                    .child(self.teams_button(
                        "team-line-copy",
                        tr!(ctx = "sync", "Copy"),
                        ButtonKind::Secondary,
                        cx,
                        move |_, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()));
                        },
                    ))
                    .child(small(tr!(
                        "Send this line to an owner of the team. It holds no secret. Your key stays in the keychain of this computer. The code of your key: {code}",
                        code = t.me.map(|k| k.code()).unwrap_or_default()
                    )));
            }
        }
        if self.teams_page.ask == Some(Ask::Leave) {
            let owners = t.people.iter().filter(|p| p.role == Role::Owner).count();
            if t.role() == Some(Role::Owner) && owners == 1 {
                row = row.child(words(
                    tr!(
                        safety,
                        "You are the only owner. When you leave, your key is deleted and nobody can change the list of people any more. Add a second owner first."
                    ),
                    color::WARN,
                ));
            }
            let (a, b) = (t.id.clone(), t.id.clone());
            row = row
                .child(words(
                    tr!("Your sessions of this team: keep them as your own, or remove them here? Those you never opened go in any case. If you are on the list of people, ask an owner to take you off."),
                    color::TEXT,
                ))
                .child(self.teams_button(
                    "team-leave-keep",
                    tr!(button, "Keep them and leave"),
                    ButtonKind::Secondary,
                    cx,
                    move |ws, cx| ws.teams_leave(&a, true, cx),
                ))
                .child(self.teams_button(
                    "team-leave-drop",
                    tr!(button, "Remove them and leave"),
                    ButtonKind::Danger,
                    cx,
                    move |ws, cx| ws.teams_leave(&b, false, cx),
                ))
                .child(self.teams_button(
                    "team-leave-no",
                    tr!(button, ctx = "session tree", "Cancel"),
                    ButtonKind::Ghost,
                    cx,
                    |ws, cx| {
                        ws.teams_page.ask = None;
                        cx.notify();
                    },
                ));
        } else {
            row = row.child(self.teams_button(
                "team-leave",
                tr!(button, "Leave the team\u{2026}"),
                ButtonKind::Ghost,
                cx,
                |ws, cx| {
                    ws.teams_page.ask = Some(Ask::Leave);
                    cx.notify();
                },
            ));
        }
        row.into_any_element()
    }

    /// The rows of a list that are drawn, and how many are not.
    fn teams_cut<'a, T>(&self, all: &'a [T]) -> (&'a [T], usize) {
        let n = if self.teams_page.all { MOST } else { SHOWN };
        (&all[..all.len().min(n)], all.len().saturating_sub(n))
    }

    fn teams_more(&self, more: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if more == 0 {
            return None;
        }
        let text = trn!(
            n = more,
            one = "{n} more isn't shown.",
            other = "{n} more aren't shown."
        );
        let mut row = line().child(small(text));
        if !self.teams_page.all {
            row = row.child(self.teams_button(
                "teams-all",
                tr!(button, "Show more"),
                ButtonKind::Ghost,
                cx,
                |ws, cx| {
                    ws.teams_page.all = true;
                    cx.notify();
                },
            ));
        }
        Some(row.into_any_element())
    }
}

/// Who has signed a session, by the lists of people this computer has seen.
fn signer(t: &Team, by: &Key) -> String {
    match t.person(by) {
        Some(p) => tr!("Signed by {person}.", person = say::plain(p)),
        None => tr!(
            "Signed by somebody who isn't in the team, key {code}.",
            code = by.code()
        ),
    }
}

/// Who has signed a new list of people.
fn owners_by(by: Option<&Person>) -> String {
    match by {
        Some(p) => tr!(
            safety,
            "The new list was signed by {person}, key {code}.",
            person = say::plain(&p.name),
            code = p.key.code()
        ),
        None => tr!(
            safety,
            "The new list was signed by somebody who isn't on the list you have."
        )
        .into(),
    }
}

fn names(people: &[Person]) -> String {
    let all: Vec<String> = (people.iter())
        .map(|p| format!("{} ({})", say::plain(&p.name), say::role(p.role)))
        .collect();
    all.join(", ")
}

fn facts_of(state: &State, t: &Team, ctx: &Ctx<'_>) -> One {
    let mut one = One {
        waiting: state.waiting(&t.id, ctx),
        offers: t.offers(ctx),
        ..One::default()
    };
    // Those that lead elsewhere, or whose name misleads, before the many new ones.
    one.waiting.sort_by_key(|w| w.reasons == [Reason::Many]);
    let here: HashMap<&str, &Entry> = (ctx.sessions.iter())
        .filter_map(|e| Some((e.team.as_ref().filter(|m| m.team == t.id)?.id.as_str(), e)))
        .collect();
    one.here = here.len();
    one.signed = t.signed_by(|_| true, ctx.sessions);
    let again: HashSet<&str> = (one.signed.iter().filter(|s| s.again))
        .map(|s| s.id.as_str())
        .collect();
    for (id, h) in &t.sessions {
        let name = say::plain(&h.name);
        if h.gone {
            continue;
        }
        let Some(e) = here.get(id.as_str()) else {
            if h.hidden {
                one.hidden.push((id.clone(), name));
            }
            continue;
        };
        if let Some(off) = &h.off {
            let what: Vec<String> = (myxterm_team::plan::goes_off(off).iter())
                .map(add_text)
                .collect();
            one.off.push(Off {
                id: id.clone(),
                name: name.clone(),
                what: what.join(", "),
                place: say::place(&Place::of(e)),
            });
        }
        let mine: Vec<Field> = t.differs(e, h, ctx.labels);
        if !mine.is_empty() && h.waiting.is_none() {
            let elsewhere = mine.iter().any(|f| f.is_place());
            let to = elsewhere.then(|| state.theirs(&t.id, id, ctx)).flatten();
            one.differs.push(Differs {
                entry: e.id.clone(),
                id: id.clone(),
                name: name.clone(),
                fields: say::fields(&mine),
                place: to.map(|t| say::place(&t.new)),
                first: (t.shows_first(e, h, ctx.labels)).then(|| {
                    let sides = t.sides(e, h, ctx.labels);
                    (h.hash.clone(), sides.iter().map(say::side).collect())
                }),
            });
        }
        if h.standing != Standing::Fine {
            one.files
                .push((id.clone(), name, h.standing, again.contains(id.as_str())));
        }
    }
    one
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
#[path = "teams_page_tests.rs"]
mod tests;
