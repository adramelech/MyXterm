//! What team folders (TEAM-001) say, for the question and the page: the rules give reasons, this gives words. Everything that
//! came from a folder goes through [`plain`].

use myxterm_l10n::{tr, trn};
use myxterm_sessions::Kind;
use myxterm_team::folder::BadFolder;
use myxterm_team::list::{BadList, Role};
use myxterm_team::look::OwnerChange;
use myxterm_team::plan::{Field, Reason, Side};
use myxterm_team::publish::Refused;
use myxterm_team::session::Unfit;
use myxterm_team::state::{Place, Standing, Why};

/// Text from a team, for one line.
pub(super) fn plain(s: &str) -> String {
    myxterm_sync::names::plain(s, 120)
}

/// A team's folder as people write it: Windows itself answers `\\?\C:\team`, which nobody typed.
pub(super) fn folder(dir: &str) -> String {
    plain(&myxterm_files::local::without_verbatim(dir).unwrap_or_else(|| dir.to_owned()))
}

pub(super) fn role(r: Role) -> &'static str {
    match r {
        Role::Owner => tr!(ctx = "role in a team", "Owner"),
        Role::Editor => tr!(ctx = "role in a team", "Editor"),
    }
}

pub(super) fn field(f: Field) -> &'static str {
    match f {
        Field::Name => tr!(ctx = "session field", "Name"),
        Field::Folder => tr!(ctx = "session field", "Folder"),
        Field::Kind => tr!(ctx = "session field", "Type"),
        Field::Host => tr!(ctx = "session field", "Host"),
        Field::Port => tr!(ctx = "session field", "Port"),
        Field::Jump => tr!(ctx = "session field", "Jump hosts"),
        Field::Address => tr!(ctx = "session field", "Address"),
        Field::User => tr!(ctx = "session field", "User"),
        Field::Environment => tr!(ctx = "session field", "Environment"),
        Field::TerminalType => tr!(ctx = "session field", "Terminal type"),
        Field::KeepAlive => tr!(ctx = "session field", "Keepalive (s)"),
        Field::Timeout => tr!("Connect timeout (s)"),
        Field::Notes => tr!(ctx = "session field", "Notes"),
    }
}

/// A value here and the team's, such as "Environment: prod → lab".
pub(super) fn side(s: &Side) -> String {
    let value = |v: &str| match plain(v) {
        v if v.is_empty() => "\u{2013}".to_owned(),
        v => v,
    };
    format!(
        "{}: {} \u{2192} {}",
        field(s.field),
        value(&s.here),
        value(&s.team)
    )
}

pub(super) fn fields(all: &[Field]) -> String {
    let names: Vec<&str> = all.iter().map(|f| field(*f)).collect();
    names.join(", ")
}

/// "SSH ops1:2222 via gate".
pub(super) fn place(p: &Place) -> String {
    let at = match (&p.url, p.port) {
        (Some(u), _) => plain(u),
        (None, Some(n)) if p.host.contains(':') => format!("[{}]:{n}", plain(&p.host)),
        (None, Some(n)) => format!("{}:{n}", plain(&p.host)),
        (None, None) => plain(&p.host),
    };
    let at = format!("{} {at}", p.kind.name());
    match &p.jump {
        Some(j) => tr!("{target} via {jump}", target = at, jump = plain(j)),
        None => at,
    }
}

/// Whether what is typed there can be read on the way.
pub(super) fn open_to_all(p: &Place) -> bool {
    p.kind == Kind::Telnet
        || (p.url.as_deref()).is_some_and(|u| u.trim_start().to_lowercase().starts_with("http:"))
}

pub(super) fn reason(r: &Reason) -> String {
    match r {
        Reason::Place => tr!(safety, "It leads to another place.").into(),
        Reason::User => tr!(safety, "It signs in as somebody else.").into(),
        Reason::Mine(f) => tr!(
            "You have changed this here yourself: {fields}.",
            fields = fields(f)
        ),
        Reason::Looser => tr!(safety, "It would no longer be guarded as PROD.").into(),
        Reason::Lab => tr!(
            safety,
            "It would become a lab session, where fewer questions are asked."
        )
        .into(),
        Reason::SameName(f) => tr!(
            safety,
            "You know the name \u{201c}{name}\u{201d}, but it led to {place}.",
            name = plain(&f.name),
            place = place(&f.place)
        ),
        Reason::Many => tr!(safety, "It came together with very many others.").into(),
        Reason::Production => tr!(safety, "It is PROD here.").into(),
        Reason::InUse(what) => {
            let what: Vec<String> = what.iter().map(super::sync_page::add_text).collect();
            tr!(
                safety,
                "This computer adds: {what}.",
                what = what.join(", ")
            )
        }
        Reason::Replaced => tr!(safety, "Another session with its name waits.").into(),
    }
}

pub(super) fn bad_file(w: Why, n: usize) -> String {
    match w {
        Why::Damaged => trn!(
            n = n,
            one = "{n} file in the folder can't be read.",
            other = "{n} files in the folder can't be read."
        ),
        Why::Unsigned => trn!(
            n = n,
            one = "{n} file in the folder isn't signed or was changed outside MyXterm. It isn't used.",
            other = "{n} files in the folder aren't signed or were changed outside MyXterm. They aren't used."
        ),
        Why::Newer => trn!(
            n = n,
            one = "{n} file was written by a newer MyXterm.",
            other = "{n} files were written by a newer MyXterm."
        ),
        Why::OtherTeam => trn!(
            n = n,
            one = "{n} file belongs to another team.",
            other = "{n} files belong to another team."
        ),
        Why::Refused => trn!(
            n = n,
            one = "{n} file has something in it that MyXterm doesn't accept.",
            other = "{n} files have something in them that MyXterm doesn't accept."
        ),
    }
}

/// How the file of one session stands. `None`: nothing to say.
pub(super) fn standing(s: Standing) -> Option<&'static str> {
    Some(match s {
        Standing::Fine => return None,
        Standing::Missing => tr!("Its file is gone from the folder."),
        Standing::Older => tr!(
            safety,
            "The folder has an older version of it than this computer has seen."
        ),
        Standing::Two => tr!(
            safety,
            "The folder has two different versions of it with the same number."
        ),
        Standing::Stranger => tr!(
            safety,
            "Its file was signed by somebody who isn't in the team."
        ),
        Standing::Bad(Why::Unsigned) => tr!(
            safety,
            "Its file isn't signed any more: somebody has changed it outside MyXterm."
        ),
        Standing::Bad(Why::Newer) => tr!("Its file was written by a newer MyXterm."),
        Standing::Bad(_) => tr!("Its file is damaged."),
    })
}

fn unfit(u: Unfit) -> &'static str {
    match u {
        Unfit::Kind => tr!("Sessions of this type can't be shared with a team yet."),
        Unfit::Name => tr!("Its name can't be used in a team."),
        Unfit::Folder => tr!("Its folder can't be used in a team."),
        Unfit::Host => tr!("Its host can't be used in a team."),
        Unfit::Port => tr!("Its port can't be used in a team."),
        Unfit::Jump => tr!("Its jump hosts can't be used in a team."),
        Unfit::User => tr!("Its user name can't be used in a team."),
        Unfit::Address => tr!("Its web address can't be used in a team."),
        Unfit::Environment => tr!("Its environment can't be used in a team."),
        Unfit::Notes => tr!("Its notes are too long or hide characters."),
        Unfit::Option => tr!("Its terminal type or one of its times can't be used in a team."),
        Unfit::Through => tr!(
            "It goes through a proxy, a gateway or another session, and the team wouldn't get that part."
        ),
    }
}

pub(super) fn unfit_text(u: Unfit) -> String {
    unfit(u).to_owned()
}

pub(super) fn bad_folder(e: &BadFolder) -> String {
    match e {
        BadFolder::Root => tr!("Choose a folder on the drive, not the whole drive.").into(),
        BadFolder::Own => {
            tr!("This folder belongs to MyXterm or holds your keys. Choose another one.").into()
        }
        BadFolder::Missing => tr!("This folder can't be opened.").into(),
        BadFolder::Moved => tr!(
            safety,
            "The folder has moved: something else is in its place now. Choose it again."
        )
        .into(),
        BadFolder::System(e) => plain(e),
    }
}

/// Names of files, for one line.
pub(super) fn files(all: &[String]) -> String {
    let all: Vec<String> = all.iter().take(8).map(|n| plain(n)).collect();
    all.join(", ")
}

/// One thing that a new list of people does to the owners (review R2 N4). Whoever wrote the list chose the names in it, so each
/// comes with the code of its key.
pub(super) fn owner_change(o: &OwnerChange) -> String {
    match o {
        OwnerChange::New(p) => tr!(
            safety,
            "New owner: {person}, key {code}.",
            person = plain(&p.name),
            code = p.key.code()
        ),
        OwnerChange::Gone(p) => tr!(
            safety,
            "No longer an owner: {person}, key {code}.",
            person = plain(&p.name),
            code = p.key.code()
        ),
        OwnerChange::OtherKey { now, before } => tr!(
            safety,
            "\u{201c}{person}\u{201d} has another key than the one you have under this name: {new}, not {old}. It may be somebody else.",
            person = plain(&now.name),
            new = now.key.code(),
            old = before.code()
        ),
        OwnerChange::Renamed { now, before } => tr!(
            safety,
            "The key {code}, which you have as \u{201c}{old}\u{201d}, is called \u{201c}{person}\u{201d} now.",
            code = now.key.code(),
            old = plain(before),
            person = plain(&now.name)
        ),
    }
}

fn bad_list(b: &BadList) -> &'static str {
    match b {
        BadList::Newer => {
            tr!("The team's list of people was written by a newer MyXterm. Update this one.")
        }
        _ => tr!(
            safety,
            "The team's list of people is damaged or not properly signed."
        ),
    }
}

pub(super) fn refused(r: &Refused) -> String {
    use myxterm_team::lines::NotThis;
    match r {
        Refused::Folder(e) => tr!(
            "The team's folder can't be used: {error}",
            error = plain(e)
        ),
        Refused::NoTeam => tr!("There is no team in this folder.").into(),
        Refused::List(b) => bad_list(b).into(),
        Refused::NotThis(NotThis::Team) => tr!(
            safety,
            "This folder belongs to another team than the invitation."
        )
        .into(),
        Refused::NotThis(NotThis::Older) => tr!(
            safety,
            "The folder has an older list of people than the invitation. It may not be up to date yet."
        )
        .into(),
        Refused::Already => tr!("This computer is in this team already.").into(),
        Refused::TooManyTeams => tr!("This computer is in as many teams as it can be.").into(),
        Refused::Two(all) => tr!(
            safety,
            "There is more than one list of people in the folder, and they don't follow from each other: {files}. Ask an owner which one is right.",
            files = files(all)
        ),
        Refused::NotYours => tr!(
            safety,
            "You haven't opened this session here, or it leads elsewhere here. Look at its place in Settings > Teams before you sign it."
        )
        .into(),
        Refused::NotAllowed => tr!("You aren't allowed to do that in this team.").into(),
        Refused::Changed => tr!(
            "Somebody else has changed it meanwhile. Look at their version first; nothing was written."
        )
        .into(),
        Refused::Newer => tr!(
            "A newer MyXterm wrote it, with something this one doesn't know. Update this one first."
        )
        .into(),
        Refused::Full => tr!("The team is full.").into(),
        Refused::Unfit(u) => unfit(*u).into(),
        Refused::Name => tr!("This name can't be used, or somebody in the team has it.").into(),
        Refused::System(e) => plain(e),
    }
}
