//! What a team folder may hold, as arbitrary bytes: the list of people, a session, and the two lines people send each other.
//! Nothing panics, nothing unsigned gets through, what is accepted can be written and read again as the same, and a session
//! that was signed by somebody of the team still obeys the rules for hosts, users and names.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_team::keys::Private;
use myxterm_team::lines::{Invite, parse_editor_line};
use myxterm_team::list::{Chain, MAX_OWNERS, MAX_PEOPLE, walk};
use myxterm_team::session::{Doc, sign_again};

const TEAM: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fuzz_target!(|data: &[u8]| {
    if let Ok(c) = Chain::parse(data) {
        assert_eq!(Chain::parse(&c.to_bytes()).as_ref(), Ok(&c));
        for l in c.lists() {
            assert!((1..=MAX_OWNERS).contains(&l.owners().len()) && l.people.len() <= MAX_PEOPLE);
        }
        let _ = walk(&c.hashes(), &c, None);
    }
    // A signature found by chance would be news.
    let _ = Doc::parse(data, TEAM);
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(i) = Invite::parse(text) {
        assert_eq!(Invite::parse(&i.line()), Ok(i));
    }
    let _ = parse_editor_line(text);
    // The same signed by an editor: what the parser and the rules do with it.
    let k = Private::from_bytes(&[1; 32]).expect("a key");
    let Some(signed) = sign_again(text, &k) else {
        return;
    };
    let Ok(d) = Doc::parse(&signed, TEAM) else {
        return;
    };
    assert_eq!(d.by, k.key());
    if let Some(b) = d.body {
        assert_eq!(b.check(), Ok(()));
        for t in [&b.name, &b.host].into_iter().chain(&b.jump).chain(&b.user) {
            assert!(!t.chars().any(char::is_control) && !t.starts_with('-') || *t == b.name);
        }
        let (_, again) =
            Doc::write(TEAM, &d.id, d.rev, Ok(&b), &k, d.time).expect("it can be written");
        assert_eq!(again.body, Some(b));
    }
});
