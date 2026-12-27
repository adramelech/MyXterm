use super::*;

fn word(text: &str) -> Span {
    Span {
        text: text.into(),
        ..Span::default()
    }
}

#[test]
fn a_page_reads_as_it_was_meant() {
    let p = Page::read(
        "X",
        "# Title: `sz` & more\n\nTwo lines\nof one **bold `x`** text, see [the\nother](B.md#a-b).\n\n- one\n  goes on\n  - deeper\n12. twelve\n\n> quote\n> two\n\n| A | B |\n|---|---|\n| `a|b` | c \\| d |\n\n````text\n```\n  in\n````\n\n    indented\n",
    );
    assert_eq!(p.title, "Title: sz & more");
    let link = Some(Link::Page {
        name: "B".into(),
        anchor: Some("a-b".into()),
    });
    let code = |t: &str, bold| Span {
        text: t.into(),
        code: true,
        bold,
        link: None,
    };
    let block = |lines: &[&str]| Block::Code(lines.iter().map(|l| l.to_string()).collect());
    let item = |depth, marker: &str, text: &str| Block::Item {
        depth,
        marker: marker.into(),
        text: vec![word(text)],
    };
    assert_eq!(
        p.blocks,
        [
            Block::Heading {
                level: 1,
                text: vec![word("Title: "), code("sz", false), word(" & more")],
                anchor: "title-sz--more".into(),
            },
            Block::Paragraph(vec![
                word("Two lines of one "),
                Span {
                    bold: true,
                    ..word("bold ")
                },
                code("x", true),
                word(" text, see "),
                Span {
                    link,
                    ..word("the other")
                },
                word("."),
            ]),
            item(0, "•", "one goes on"),
            item(1, "•", "deeper"),
            item(0, "12.", "twelve"),
            Block::Quote(vec![word("quote two")]),
            Block::Row {
                cells: vec![vec![word("A")], vec![word("B")]],
                head: true,
            },
            Block::Row {
                cells: vec![vec![code("a|b", false)], vec![word("c | d")]],
                head: false,
            },
            block(&["```", "  in"]),
            block(&["indented"]),
        ]
    );
}

/// Unclosed marks and odd bytes are shown, never lost and never a panic.
#[test]
fn what_is_no_markdown_stays_as_text() {
    for t in [
        "a ` b",
        "**",
        "**a",
        "[x](y",
        "[x]",
        "[a](b/c.md)",
        "[a](javascript:x)",
        "é`",
        "\\",
        "``",
        "[[a](b)",
        "ü**ü",
    ] {
        assert_eq!(plain(&spans(t)), t, "{t}");
        assert!(spans(t).iter().all(|s| s.link.is_none()), "{t}");
    }
    parse("```\nnever closed");
    parse("|\n||\n|-");
    parse("#\n# \n####### x\n1.\n-");
}

/// Every link of the pages leads somewhere, so a renamed page or heading is found here.
#[test]
fn every_link_in_the_help_leads_somewhere() {
    let pages = pages();
    assert!(pages.len() >= 30, "{}", pages.len());
    for p in &pages {
        assert!(
            matches!(p.blocks[0], Block::Heading { level: 1, .. }),
            "{}",
            p.name
        );
        for b in &p.blocks {
            let lines: Vec<&Line> = match b {
                Block::Heading { text, .. }
                | Block::Paragraph(text)
                | Block::Quote(text)
                | Block::Item { text, .. } => vec![text],
                Block::Row { cells, .. } => cells.iter().collect(),
                Block::Code(_) => vec![],
            };
            for s in lines.into_iter().flatten() {
                assert!(s.code || !s.text.contains("]("), "{}: {}", p.name, s.text);
                if let Some(Link::Page { name, anchor }) = &s.link {
                    let to = pages.iter().find(|q| q.name == *name);
                    let to = to.unwrap_or_else(|| panic!("{}: no page {name}", p.name));
                    if let Some(a) = anchor {
                        assert!(to.find_anchor(a).is_some(), "{}: no {name}#{a}", p.name);
                    }
                }
            }
        }
    }
}

#[test]
fn search_finds_every_word_and_puts_titles_first() {
    let pages = pages();
    let names = |q: &str| -> Vec<&str> {
        search(&pages, q)
            .iter()
            .map(|h| pages[h.page].name.as_str())
            .collect()
    };
    assert_eq!(names("S3 storage")[0], "S3");
    assert_eq!(names("x11 FORWARDING")[0], "X11_FORWARDING");
    assert!(names("zmodem").contains(&"ZMODEM"));
    assert!(names("  ").is_empty());
    assert!(names("zmodem qqqqxyz").is_empty(), "every word counts");
    let hit = &search(&pages, "AcceptEnv")[0];
    assert!(
        pages[hit.page].blocks[hit.block]
            .plain()
            .contains("AcceptEnv")
    );
}

#[test]
fn the_licences_are_inside_and_lose_no_word() {
    let lines = licence_lines(40);
    assert!(lines[0].contains("Third-party"), "{}", lines[0]);
    assert!(lines.iter().all(|l| l.chars().count() <= 40));
    let words = |t: &str| t.split_whitespace().map(str::len).sum::<usize>();
    let whole = include_str!("../../../THIRD_PARTY_LICENSES.md");
    assert_eq!(lines.iter().map(|l| words(l)).sum::<usize>(), words(whole));
    let mut out = Vec::new();
    wrap("ääääää bb", 5, &mut out);
    assert_eq!(out, ["äääää", "ä bb"]);
}

/// The reader knows **bold** only: a word between single stars would show its stars.
#[test]
fn no_page_shows_its_markup() {
    for page in pages() {
        for block in &page.blocks {
            let lines: Vec<&Line> = match block {
                Block::Heading { text, .. }
                | Block::Paragraph(text)
                | Block::Item { text, .. }
                | Block::Quote(text) => vec![text],
                Block::Row { cells, .. } => cells.iter().collect(),
                Block::Code(_) => vec![],
            };
            for span in lines.into_iter().flatten().filter(|s| !s.code) {
                assert!(!span.text.contains('*'), "{}: {}", page.name, span.text);
            }
        }
    }
}
