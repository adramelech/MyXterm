//! REG-292 (A1), REG-293 (A2): who is in the team, and how somebody joins it.

mod common;
use common::*;
use myxterm_team::keys::{Key, Private};
use myxterm_team::lines::{BadLine, Invite, NotThis, editor_line, parse_editor_line};
use myxterm_team::list::*;

fn held(c: &Chain, n: usize) -> Vec<String> {
    c.hashes()[..n].to_vec()
}

fn grow(c: &Chain, people: Vec<Person>, by: u8) -> Chain {
    c.with(people, &key(by), 300).expect("a list")
}

#[test]
fn what_is_written_is_read() {
    let c = team();
    assert_eq!(Chain::parse(&c.to_bytes()), Ok(c.clone()));
    // Git gives Windows other line ends.
    let crlf = String::from_utf8(c.to_bytes())
        .unwrap()
        .replace('\n', "\r\n");
    assert_eq!(Chain::parse(crlf.as_bytes()), Ok(c));
}

#[test]
fn only_an_owner_of_the_list_before_signs_the_next() {
    let c = team();
    let all = vec![owner("Anna", 1), editor("Ben", 2), editor("Carl", 3)];
    // An editor; a stranger; a stranger who names himself owner in the list he signs.
    assert_eq!(c.with(all.clone(), &key(2), 1), Err(BadList::Chain(3)));
    assert_eq!(c.with(all, &key(9), 1), Err(BadList::Chain(3)));
    assert_eq!(
        c.with(vec![owner("Mal", 9)], &key(9), 1),
        Err(BadList::Chain(3))
    );
    // A former owner.
    let two = grow(&c, vec![owner("Anna", 1), owner("Ben", 2)], 1);
    let gone = grow(&two, vec![owner("Ben", 2)], 2);
    assert_eq!(
        gone.with(vec![owner("Anna", 1)], &key(1), 1),
        Err(BadList::Chain(5))
    );
}

#[test]
fn a_changed_or_cut_file_is_no_list() {
    let c = team();
    let text = String::from_utf8(c.to_bytes()).unwrap();
    assert_eq!(
        Chain::parse(text.replace("Ben", "Bea").as_bytes()),
        Err(BadList::Chain(2))
    );
    assert_eq!(
        Chain::parse(text.replace("Net ops", "Net 0ps").as_bytes()),
        Err(BadList::Chain(1))
    );
    let editor = text.replace("role = \"editor\"", "role = \"owner\"");
    assert_eq!(Chain::parse(editor.as_bytes()), Err(BadList::Chain(2)));
    // The first list taken away: what is left starts nowhere.
    let from = text.rfind("[[list]]").unwrap();
    let without = format!("version = 1\n{}", &text[from..]);
    assert_eq!(Chain::parse(without.as_bytes()), Err(BadList::Chain(2)));
    assert_eq!(
        Chain::parse(text.replace("version = 1", "version = 2").as_bytes()),
        Err(BadList::Newer)
    );
    assert_eq!(Chain::parse(b""), Err(BadList::Format));
    assert_eq!(
        Chain::parse(&vec![b'#'; MAX_FILE + 1]),
        Err(BadList::Format)
    );
}

/// A list put behind another one than it was made for: two halves of two forks.
#[test]
fn a_list_follows_exactly_one() {
    let first = Chain::found("Net ops", "Anna", &key(1), 100).unwrap();
    let a = grow(&first, vec![owner("Anna", 1), editor("Ben", 2)], 1);
    let b = grow(&first, vec![owner("Anna", 1), editor("Carl", 3)], 1);
    let c = grow(&b, vec![owner("Anna", 1), editor("Dana", 4)], 1);
    let lists = |c: &Chain| -> Vec<String> {
        let text = String::from_utf8(c.to_bytes()).unwrap();
        text.split("[[list]]").map(str::to_owned).collect()
    };
    let (a, c) = (lists(&a), lists(&c));
    let mixed = [&a[0], &a[1], &a[2], &c[3]]
        .map(String::as_str)
        .join("[[list]]");
    assert_eq!(Chain::parse(mixed.as_bytes()), Err(BadList::Chain(3)));
}

#[test]
fn the_rules_for_people() {
    let c = team();
    let bad = |people: Vec<Person>| assert_eq!(c.with(people, &key(1), 1), Err(BadList::People(3)));
    bad(vec![editor("Ben", 2)]);
    bad(vec![]);
    bad((1..=4)
        .map(|n| {
            owner(
                &format!("Owner {}", ["a", "b", "c", "d"][n as usize - 1]),
                n,
            )
        })
        .collect());
    // Names one takes for each other, one key twice, names that hide something.
    bad(vec![owner("Anna", 1), editor("Аnna", 2)]);
    bad(vec![owner("Anna", 1), editor("Ben", 2), editor("ben ", 3)]);
    bad(vec![owner("Anna", 1), editor("Ben", 1)]);
    bad(vec![owner("Anna", 1), editor("B\u{202e}en", 2)]);
    bad(vec![owner("Anna", 1), editor("", 2)]);
    bad(vec![owner("Anna", 1), editor(&"x".repeat(41), 2)]);
}

#[test]
fn a_member_walks_over_the_lists_it_has_missed() {
    let c3 = grow(&team(), vec![owner("Anna", 1), editor("Carl", 3)], 1);
    let c4 = grow(&c3, vec![owner("Anna", 1), editor("Dana", 4)], 1);
    let c5 = grow(&c4, vec![owner("Anna", 1)], 1);
    let w = walk(&held(&c5, 3), &c5, None);
    assert_eq!(
        w,
        Walk {
            to: Some(4),
            stop: Stop::No
        }
    );
    assert_eq!(
        walk(&c5.hashes(), &c5, None),
        Walk {
            to: None,
            stop: Stop::No
        }
    );
    // The folder went back: a backup, or somebody holds it back.
    assert_eq!(
        walk(&c5.hashes(), &c3, None),
        Walk {
            to: None,
            stop: Stop::Older
        }
    );
}

#[test]
fn a_change_of_the_owners_waits_for_a_yes_to_exactly_that_list() {
    let c = team();
    let c3 = grow(&c, vec![owner("Anna", 1), editor("Carl", 3)], 1);
    let c4 = grow(&c3, vec![owner("Mal", 9)], 1);
    let c5 = grow(&c4, vec![owner("Mal", 9), editor("Mel", 8)], 9);
    let wait = Walk {
        to: Some(2),
        stop: Stop::Owners(c5.last().hash.clone()),
    };
    // The harmless list before it is taken, nothing after it.
    assert_eq!(walk(&held(&c, 2), &c5, None), wait);
    assert_eq!(walk(&held(&c, 2), &c5, Some(&c4.last().hash)), wait);
    let yes = walk(&held(&c, 2), &c5, Some(&c5.last().hash));
    assert_eq!(
        yes,
        Walk {
            to: Some(4),
            stop: Stop::No
        }
    );
    // An owner added is a change of the owners too.
    let two = grow(&c, vec![owner("Anna", 1), owner("Ben", 2)], 1);
    assert_eq!(
        walk(&c.hashes(), &two, None).stop,
        Stop::Owners(two.last().hash.clone())
    );
}

#[test]
fn a_fork_waits_and_another_team_never_goes() {
    let c = team();
    let a = grow(&c, vec![owner("Anna", 1)], 1);
    let b = grow(
        &c,
        vec![owner("Anna", 1), editor("Ben", 2), editor("Carl", 3)],
        1,
    );
    let w = walk(&a.hashes(), &b, None);
    assert_eq!(
        w,
        Walk {
            to: None,
            stop: Stop::Split(b.last().hash.clone())
        }
    );
    assert_eq!(
        walk(&a.hashes(), &b, Some(&b.last().hash)),
        Walk {
            to: Some(2),
            stop: Stop::No
        }
    );
    let other = Chain::found("Net ops", "Anna", &key(1), 100).unwrap();
    assert_ne!(other.id(), c.id());
    assert_eq!(
        walk(&c.hashes(), &other, Some(&other.last().hash)).stop,
        Stop::OtherTeam
    );
}

#[test]
fn the_chain_has_an_end() {
    let mut c = team();
    while c.lists().len() < MAX_LISTS {
        c = grow(&c, c.last().people.clone(), 1);
    }
    assert_eq!(
        c.with(vec![owner("Anna", 1)], &key(1), 1),
        Err(BadList::Full)
    );
    assert!(c.to_bytes().len() < MAX_FILE);
    assert!(Chain::parse(&c.to_bytes()).is_ok());
}

/// A list a newer MyXterm wrote with more in it is still a list, and what is written after it keeps that.
#[test]
fn what_is_not_known_stays() {
    let c = team();
    let text = String::from_utf8(c.to_bytes()).unwrap();
    assert!(Chain::parse(format!("{text}\n[more]\na = 1\n").as_bytes()).is_ok());
}

#[test]
fn the_code_never_changes_and_is_read_as_people_write() {
    let c = team();
    let code = team_code(c.id());
    assert_eq!(code.len(), 23);
    let more = grow(&c, vec![owner("Anna", 1), editor("Carl", 3)], 1);
    assert_eq!(team_code(more.id()), code);
    assert!(is_code(&code, c.id()));
    assert!(is_code(
        &format!(
            " {} ",
            code.to_uppercase().replace('-', " ").replace('0', "O")
        ),
        c.id()
    ));
    assert!(!is_code(&code[..22], c.id()));
    assert!(!is_code("", c.id()));
    assert!(!is_code("", ""));
    assert!(!is_code(
        &code,
        Chain::found("Net ops", "Anna", &key(1), 1).unwrap().id()
    ));
}

#[test]
fn an_invitation_names_the_team_and_how_new_its_list_is() {
    let c = team();
    let line = Invite::of(&c).line();
    let i = Invite::parse(&format!("  {line}\n")).unwrap();
    assert_eq!(i, Invite::of(&c));
    assert_eq!(i.fits(&c), Ok(()));
    let newer = grow(&c, vec![owner("Anna", 1)], 1);
    assert_eq!(i.fits(&newer), Ok(()));
    // The attacker's own team in the folder; the list from before Ben was taken off.
    let other = Chain::found("Net ops", "Anna", &key(9), 1).unwrap();
    assert_eq!(i.fits(&other), Err(NotThis::Team));
    assert_eq!(Invite::of(&newer).fits(&c), Err(NotThis::Older));
    let fork = grow(&c, vec![owner("Anna", 1), editor("Mal", 9)], 1);
    assert_eq!(Invite::of(&newer).fits(&fork), Err(NotThis::Older));
}

#[test]
fn a_line_that_was_cut_or_changed_is_said() {
    let line = Invite::of(&team()).line();
    for n in 0..line.len() {
        assert!(Invite::parse(&line[..n]).is_err(), "{n}");
    }
    assert_eq!(
        Invite::parse(&line.replace("Net ops", "Net Ops")),
        Err(BadLine::Damaged)
    );
    assert_eq!(
        Invite::parse(&line.replacen(":1:", ":2:", 1)),
        Err(BadLine::Newer)
    );
    assert_eq!(Invite::parse("hello"), Err(BadLine::Other));
    let e = editor_line("Ben: ops", &key(2).key());
    assert_eq!(
        parse_editor_line(&e),
        Ok(("Ben: ops".to_owned(), key(2).key()))
    );
    assert_eq!(parse_editor_line(&line), Err(BadLine::Other));
    assert_eq!(
        parse_editor_line(&e.replace("Ben", "Bem")),
        Err(BadLine::Damaged)
    );
}

#[test]
fn a_key_has_a_short_code_and_is_never_printed() {
    let k = Private::new().unwrap();
    assert_eq!(k.key().code().len(), 11);
    assert_ne!(k.key().code(), key(1).key().code());
    assert_eq!(format!("{k:?}"), "Private(..)");
    let back = Private::from_bytes(&k.to_bytes()[..]).unwrap();
    assert_eq!(back.key(), k.key());
    assert_eq!(Key::parse(&k.key().to_string()), Some(k.key()));
}

/// The seeds of the fuzz target are real files.
#[test]
fn the_fuzz_seeds_are_what_is_written() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/seeds");
    if std::env::var_os("MYXTERM_WRITE_SEEDS").is_some() {
        let c = team();
        std::fs::write(dir.join("team.toml"), c.to_bytes()).unwrap();
        std::fs::write(dir.join("invite"), Invite::of(&c).line()).unwrap();
        std::fs::write(dir.join("editor"), editor_line("Ben", &key(2).key())).unwrap();
    }
    let read = |n: &str| std::fs::read(dir.join(n)).unwrap();
    let c = Chain::parse(&read("team.toml")).unwrap();
    let line = String::from_utf8(read("invite")).unwrap();
    assert_eq!(Invite::parse(&line).unwrap().fits(&c), Ok(()));
    let line = String::from_utf8(read("editor")).unwrap();
    assert!(parse_editor_line(&line).is_ok());
}
