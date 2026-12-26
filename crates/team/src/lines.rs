//! The two lines people send each other by chat or mail. Neither holds a secret. The check at the end finds a line that was cut
//! or changed on its way; who sent it is for the person to know.

use crate::keys::{Key, decode, encode};
use crate::list::{Chain, MAX_PERSON, MAX_TEAM_NAME};
use crate::{is_hex, plain_name};
use sha2::Digest as _;

const INVITE: &str = "myxterm-team";
const EDITOR: &str = "myxterm-editor";
/// The longest line that is looked at.
const MAX_LINE: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadLine {
    /// Another kind of text.
    Other,
    /// Cut or changed on its way.
    Damaged,
    /// From a newer MyXterm.
    Newer,
}

/// "Invite…": which team, and how new its list of people is at least.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub team: String,
    pub id: String,
    pub rev: u32,
    pub hash: String,
}

/// Why a folder isn't the one of the invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotThis {
    /// Another team's.
    Team,
    /// Its list of people is older than the invitation, or another one.
    Older,
}

fn check(text: &str) -> String {
    let mut h = sha2::Sha256::new();
    h.update(b"MYXTEAM line\0");
    h.update(text);
    encode(&h.finalize())[..8].to_owned()
}

/// `kind:1:a:b:…:name:check`. The name may hold colons.
fn join(kind: &str, parts: &[&str]) -> String {
    let text = format!("{kind}:1:{}", parts.join(":"));
    format!("{text}:{}", check(&text))
}

fn split<'a>(line: &'a str, kind: &str) -> Result<&'a str, BadLine> {
    let line = line.trim();
    if line.len() > MAX_LINE {
        return Err(BadLine::Other);
    }
    let rest = line.strip_prefix(kind).and_then(|r| r.strip_prefix(':'));
    let (version, _) = rest.and_then(|r| r.split_once(':')).ok_or(BadLine::Other)?;
    match version.parse::<u32>() {
        Ok(1) => {}
        Ok(v) if v > 1 => return Err(BadLine::Newer),
        _ => return Err(BadLine::Damaged),
    }
    let (text, sum) = line.rsplit_once(':').ok_or(BadLine::Damaged)?;
    if check(text) != sum {
        return Err(BadLine::Damaged);
    }
    text.get(kind.len() + 3..).ok_or(BadLine::Damaged)
}

fn hex(s: &str) -> Option<String> {
    let b = decode::<32>(s)?;
    Some(b.iter().map(|b| format!("{b:02x}")).collect())
}

fn short(hash: &str) -> String {
    let b: Vec<u8> = (0..32)
        .filter_map(|n| u8::from_str_radix(hash.get(2 * n..2 * n + 2)?, 16).ok())
        .collect();
    encode(&b)
}

impl Invite {
    pub fn of(chain: &Chain) -> Invite {
        let last = chain.last();
        Invite {
            team: last.team.clone(),
            id: chain.id().to_owned(),
            rev: last.rev,
            hash: last.hash.clone(),
        }
    }

    pub fn line(&self) -> String {
        let rev = self.rev.to_string();
        join(
            INVITE,
            &[&short(&self.id), &rev, &short(&self.hash), &self.team],
        )
    }

    pub fn parse(line: &str) -> Result<Invite, BadLine> {
        let mut p = split(line, INVITE)?.splitn(4, ':');
        let mut next = || p.next().ok_or(BadLine::Damaged);
        let (id, rev, hash, team) = (next()?, next()?, next()?, next()?);
        let i = Invite {
            team: team.to_owned(),
            id: hex(id).ok_or(BadLine::Damaged)?,
            rev: rev.parse().map_err(|_| BadLine::Damaged)?,
            hash: hex(hash).ok_or(BadLine::Damaged)?,
        };
        let ok = i.rev > 0 && plain_name(&i.team, MAX_TEAM_NAME) && is_hex(&i.id, 64);
        if ok { Ok(i) } else { Err(BadLine::Damaged) }
    }

    /// Whether the folder's lists are those of this invitation, or go on from them.
    pub fn fits(&self, chain: &Chain) -> Result<(), NotThis> {
        if chain.id() != self.id {
            return Err(NotThis::Team);
        }
        match chain.lists().get(self.rev as usize - 1) {
            Some(l) if l.hash == self.hash => Ok(()),
            _ => Err(NotThis::Older),
        }
    }
}

/// "I want to edit": a name and a public key.
pub fn editor_line(name: &str, key: &Key) -> String {
    join(EDITOR, &[&key.to_string(), name])
}

pub fn parse_editor_line(line: &str) -> Result<(String, Key), BadLine> {
    let (key, name) = split(line, EDITOR)?
        .split_once(':')
        .ok_or(BadLine::Damaged)?;
    let key = Key::parse(key).ok_or(BadLine::Damaged)?;
    if !plain_name(name, MAX_PERSON) {
        return Err(BadLine::Damaged);
    }
    Ok((name.to_owned(), key))
}
