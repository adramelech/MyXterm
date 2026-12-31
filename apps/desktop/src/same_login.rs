//! The login of another saved session for the same computer, the same way and the same account (issue #539, second half):
//! which one a sign-in card may name. Nothing here is filled in, read from the store or sent: the person presses its button
//! first, and [`crate::place::still_twin`] is looked at once more before the password goes out.

use crate::place::{ProdPlaces, Twin, saved, still_twin, twins};
use myxterm_sessions::{Entry, Kind};
use myxterm_sshterm::broker::{CredentialPlan, OfferedLogin, Still};
use myxterm_vault::{Credential, IndexEntry};

/// A login the card may name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SameLogin {
    pub(crate) twin: Twin,
    pub(crate) label: String,
    /// Whose it is, as its record says.
    pub(crate) user: String,
    /// Imported, and no server has accepted it yet.
    pub(crate) unproven: bool,
    /// The computer is a PROD session's: one more yes.
    pub(crate) prod: bool,
}

/// The records to read, away from the UI thread, before [`find`] can name one of these logins.
pub(crate) fn logins(e: &Entry) -> Vec<String> {
    twins(e).into_iter().map(|t| t.credential).collect()
}

/// The login to name on the card of `e`, which has none of its own. `user`: who signs in, when that is known already.
/// Only what was read before counts; the store isn't touched.
pub(crate) fn find(e: &Entry, user: Option<&str>) -> Option<SameLogin> {
    let twins = twins(e);
    // Nearly always: no look at any file.
    if twins.is_empty() {
        return None;
    }
    let store = crate::credentials_view::open_store().ok()?;
    let prod = ProdPlaces::now().leads(e, &saved);
    choose(
        e,
        user,
        twins,
        prod,
        |id| store.get(id).cloned(),
        crate::vault_io::cached,
        crate::ssh_tab::is_rejected,
    )
}

fn choose(
    e: &Entry,
    user: Option<&str>,
    twins: Vec<Twin>,
    prod: bool,
    row: impl Fn(&str) -> Option<IndexEntry>,
    details: impl Fn(&str) -> Option<Credential>,
    rejected: impl Fn(&str) -> bool,
) -> Option<SameLogin> {
    let same = |a: &str, b: &str| match e.kind {
        Kind::Rdp => a.to_lowercase() == b.to_lowercase(),
        _ => a == b,
    };
    let host = e.host.trim();
    let mut found: Vec<SameLogin> = Vec::new();
    for twin in twins {
        let id = &twin.credential;
        if rejected(id) || found.iter().any(|f| f.twin.credential == *id) {
            continue;
        }
        let Some((row, details)) = row(id).zip(details(id)) else {
            continue;
        };
        // A key's passphrase signs nobody in; a password manager's entry isn't fetched at sign-in yet.
        if row.kind != myxterm_vault::Kind::Password
            || row.provider.is_some()
            || details.source.is_some()
        {
            continue;
        }
        // For this host by name: not "any host" and not a pattern.
        if !(details.hosts.iter()).any(|h| h.trim().eq_ignore_ascii_case(host)) {
            continue;
        }
        let Some(whose) = details.username.filter(|u| !u.trim().is_empty()) else {
            continue;
        };
        if user.is_some_and(|u| !same(u, &whose)) {
            continue;
        }
        found.push(SameLogin {
            prod: prod || twin.prod,
            twin,
            label: row.label.clone(),
            user: whose,
            unproven: row.imported.is_some(),
        });
    }
    // Several accounts: the person says which one by typing it, not MyXterm.
    let first = found.first()?;
    found
        .iter()
        .all(|f| same(&f.user, &first.user))
        .then(|| first.clone())
}

impl SameLogin {
    pub(crate) fn still(&self, e: &Entry) -> Still {
        still_twin(e, &self.twin)
    }

    /// For the built-in SSH engine's card.
    pub(crate) fn for_ssh(self, e: &Entry) -> OfferedLogin {
        OfferedLogin {
            plan: CredentialPlan {
                still: self.still(e),
                id: self.twin.credential,
                label: self.label,
                username: Some(self.user),
                require_presence: false,
                unproven: self.unproven,
                external: None,
            },
            from: self.twin.name,
            prod: self.prod,
        }
    }

    /// The line above the button or the box: whose login it is and from where.
    pub(crate) fn says(&self) -> String {
        text(&self.label, &self.twin.name)
    }
}

pub(crate) fn text(label: &str, from: &str) -> String {
    myxterm_l10n::tr!(
        safety,
        "\u{201c}{label}\u{201d} is saved for this address and account (session \u{201c}{session}\u{201d}). It isn't used unless you choose it.",
        label = label,
        session = from
    )
}

/// Part of the extra yes on PROD when "always" is ticked, too: the press agrees to more than this sign-in.
pub(crate) fn becomes_own_text(label: &str) -> String {
    myxterm_l10n::tr!(
        safety,
        "If the server accepts \u{201c}{label}\u{201d}, it becomes this session's own login.",
        label = label
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_vault::ExternalRef;

    fn entry(kind: Kind, user: Option<&str>) -> Entry {
        Entry {
            id: "s-new".into(),
            name: "new".into(),
            kind,
            host: "DB.lab.example".into(),
            user: user.map(Into::into),
            ..Entry::default()
        }
    }

    fn twin(n: u32) -> Twin {
        Twin {
            session: format!("s-{n}"),
            name: format!("db {n}"),
            credential: format!("c-{n}"),
            prod: false,
        }
    }

    fn login(n: u32, user: &str) -> Credential {
        let mut c = Credential::new(&format!("login {n}"), myxterm_vault::Kind::Password);
        c.id = format!("c-{n}");
        c.username = Some(user.into());
        c.hosts = vec!["db.lab.example".into()];
        c
    }

    fn row(c: &Credential) -> IndexEntry {
        IndexEntry {
            id: c.id.clone(),
            label: c.label.clone(),
            kind: c.kind,
            require_presence: c.require_presence,
            provider: None,
            unencrypted: false,
            imported: None,
        }
    }

    fn chosen(e: &Entry, user: Option<&str>, logins: &[Credential]) -> Option<String> {
        let twins = (1..=logins.len() as u32).map(twin).collect();
        let get = |id: &str| logins.iter().find(|c| c.id == id);
        choose(
            e,
            user,
            twins,
            false,
            |id| get(id).map(row),
            |id| get(id).cloned(),
            |_| false,
        )
        .map(|s| s.label)
    }

    #[test]
    fn only_a_password_for_this_host_by_name_and_this_user_is_offered() {
        let ssh = entry(Kind::Ssh, Some("ops"));
        let good = login(1, "ops");
        let is = |c: &Credential| chosen(&ssh, Some("ops"), std::slice::from_ref(c));
        assert_eq!(is(&good).as_deref(), Some("login 1"));
        let change = |f: &dyn Fn(&mut Credential)| {
            let mut c = good.clone();
            f(&mut c);
            c
        };
        type Edit<'a> = (&'a str, &'a dyn Fn(&mut Credential));
        let edits: [Edit; 7] = [
            ("another user", &|c| c.username = Some("root".into())),
            ("capitals count on SSH", &|c| {
                c.username = Some("OPS".into())
            }),
            ("no user", &|c| c.username = None),
            ("any host", &|c| c.hosts.clear()),
            ("a pattern", &|c| c.hosts = vec!["*.lab.example".into()]),
            ("a key's passphrase", &|c| {
                c.kind = myxterm_vault::Kind::KeyPassphrase
            }),
            ("a password manager's", &|c| {
                c.source = Some(ExternalRef::KeePassXc {
                    database_path: "/x.kdbx".into(),
                    entry_path: "db".into(),
                })
            }),
        ];
        for (what, edit) in edits {
            assert_eq!(is(&change(edit)), None, "{what}");
        }
    }

    #[test]
    fn a_refused_login_and_one_whose_record_was_not_read_are_left_out() {
        let e = entry(Kind::Ssh, Some("ops"));
        let c = login(1, "ops");
        let pick = |read: bool, refused: bool| {
            choose(
                &e,
                Some("ops"),
                vec![twin(1)],
                false,
                |_| Some(row(&c)),
                |_| read.then(|| c.clone()),
                |_| refused,
            )
        };
        assert!(pick(true, false).is_some());
        assert!(pick(false, false).is_none() && pick(true, true).is_none());
    }

    #[test]
    fn without_a_user_only_the_single_account_is_named() {
        let e = entry(Kind::Rdp, None);
        let one = [login(1, "LAB\\ops"), login(2, "lab\\OPS")];
        assert_eq!(chosen(&e, None, &one).as_deref(), Some("login 1"));
        let two = [login(1, "LAB\\ops"), login(2, "LAB\\admin")];
        assert_eq!(chosen(&e, None, &two), None);
        assert_eq!(
            chosen(&e, Some("lab\\admin"), &two).as_deref(),
            Some("login 2")
        );
    }

    #[test]
    fn prod_on_either_side_asks_once_more() {
        let e = entry(Kind::Ssh, Some("ops"));
        let c = login(1, "ops");
        let prod = |here: bool, there: bool| {
            let t = Twin {
                prod: there,
                ..twin(1)
            };
            let row = |_: &str| Some(row(&c));
            choose(&e, None, vec![t], here, row, |_| Some(c.clone()), |_| false)
                .expect("offered")
                .prod
        };
        assert_eq!(
            [prod(false, false), prod(true, false), prod(false, true)],
            [false, true, true]
        );
    }
}
