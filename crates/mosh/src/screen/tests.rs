use super::*;
use crate::datagram::Head;
use crate::frames::Frames;
use crate::inflate::Inflater;
use crate::key::SessionKey;
use crate::pieces::{Added, Pieces};
use crate::seal::Channel;
use crate::wire::{Instruction, Parts, VERSION};

fn feed(s: &mut Screen, text: &str) {
    s.feed(text.as_bytes(), &mut |_| {});
}

/// The rows as text: a second half is left out, blanks at the end too.
fn text(s: &Screen) -> Vec<String> {
    let row = |r: &Arc<Row>| {
        let mut t = String::new();
        for (x, c) in r
            .cells()
            .iter()
            .enumerate()
            .filter(|(_, c)| c.part != Part::Second)
        {
            t.push(c.ch);
            t.extend(r.marks(x));
        }
        t.trim_end().to_owned()
    };
    s.rows().iter().map(row).collect()
}

fn after(cols: u16, rows: u16, t: &str) -> Screen {
    let mut s = Screen::blank(cols, rows);
    feed(&mut s, t);
    s
}

#[test]
fn text_wraps_and_scrolls() {
    let s = after(5, 3, "abcde");
    assert_eq!((s.cursor(), s.wraps_next()), ((4, 0), true));
    let s = after(5, 3, "abcdefg\r\nh");
    assert_eq!(
        (text(&s), s.cursor()),
        (vec!["abcde".into(), "fg".into(), "h".into()], (1, 2))
    );
    assert_eq!(
        s.rows().iter().map(|r| r.wrapped()).collect::<Vec<_>>(),
        [true, false, false]
    );
    let s = after(5, 3, "1\r\n2\r\n3\r\n4\n5");
    assert_eq!(text(&s), ["3", "4", " 5"]);
    // A long run over several rows, and only the end of it stays.
    let s = after(5, 2, "aaaaabbbbbcccccdd");
    assert_eq!(text(&s), ["ccccc", "dd"]);
    // CR and a jump take the waiting wrap back.
    assert_eq!(text(&after(3, 2, "abc\rx")), ["xbc", ""]);
    assert_eq!(text(&after(3, 2, "abc\x08x")), ["axc", ""]);
    assert_eq!(text(&after(3, 2, "abc\x1b[1;3Hx")), ["abx", ""]);
}

#[test]
fn margins() {
    let mut s = after(3, 4, "1\r\n2\r\n3\r\n4\x1b[2;3r\x1b[3;1H\n\n\x1b[rx");
    assert_eq!(text(&s), ["x", "", "", "4"]);
    s.end_step();
    assert_eq!(s.unknown(), 0);
    feed(&mut s, "\x1b[2;3r");
    s.end_step();
    assert_eq!(s.unknown(), 1, "margins left set");
    feed(&mut s, "\x1b[3;2r\x1b[1;5r");
    assert_eq!(s.unknown(), 3);
    // Below the margins the last row doesn't scroll.
    let s = after(3, 4, "1\x1b[1;2r\x1b[4;1H\n\n4");
    assert_eq!(text(&s), ["1", "", "", "4"]);
}

/// W 6.4, the two rules that aren't those of usual terminals.
#[test]
fn wide_characters_as_the_server_has_them() {
    // Alone in the last column, and no wrap.
    let s = after(3, 2, "ab漢");
    assert_eq!(
        (text(&s), s.cursor(), s.wraps_next()),
        (vec!["ab漢".into(), String::new()], (2, 0), true)
    );
    let s = after(3, 2, "ab漢\r\nx");
    assert_eq!(text(&s), ["ab漢", "x"]);
    // The second half has the background only.
    let mut s = after(6, 1, "\x1b[4;7;31;42m漢");
    let half = s.rows()[0].cells()[1];
    assert_eq!(
        (half.part, half.ch, half.pen.attrs, half.pen.fg),
        (Part::Second, ' ', 0, Color::Own)
    );
    assert_eq!(half.pen.bg, Color::Index(2));
    // Overwriting one half makes the other a blank with that background.
    feed(&mut s, "\x1b[0m\rx");
    let c = s.rows()[0].cells();
    assert_eq!(
        (c[0].ch, c[1]),
        (
            'x',
            Cell {
                pen: Pen {
                    bg: Color::Index(2),
                    ..Pen::default()
                },
                ..Cell::default()
            }
        )
    );
    let s = after(6, 1, "\x1b[41m漢漢漢\x1b[0m\x1b[1;4Hx");
    assert_eq!(text(&s), ["漢 x漢"]);
    assert_eq!(s.rows()[0].cells()[2].pen.bg, Color::Index(1));
    // Over two of them.
    assert_eq!(text(&after(6, 1, "漢字漢\x1b[1;2H字")), [" 字 漢"]);
    assert_eq!(text(&after(6, 1, "漢字漢\x1b[1;2H\x1b[2X")), ["    漢"]);
    // A soft hyphen has a column there.
    assert_eq!(after(6, 1, "a\u{ad}b").cursor(), (3, 0));
}

#[test]
fn combining_characters() {
    let mut s = after(4, 2, "e\u{301}x漢\u{300}\u{301}");
    assert_eq!(text(&s), ["e\u{301}x漢\u{300}\u{301}", ""]);
    assert!(s.wraps_next(), "they don't move");
    feed(&mut s, "\rexy\u{302}");
    assert_eq!(
        (text(&s)[0].as_str(), s.rows()[0].marks.len()),
        ("exy\u{302}", 1)
    );
    feed(&mut s, "\r\u{301}\x1b[K");
    assert_eq!(
        (text(&s)[0].as_str(), s.rows()[0].marks.len()),
        ("", 0),
        "nothing to stand on"
    );
    feed(&mut s, &format!("a{}", "\u{301}".repeat(100)));
    assert_eq!(s.rows()[0].marks.len(), MAX_MARKS);
}

#[test]
fn styles() {
    let pen = |t: &str| after(4, 1, t).pen();
    let p = pen("\x1b[0;1;3;4;5;7;8;38;5;196;48;2;1;2;3m");
    assert_eq!(
        (p.attrs, p.fg, p.bg),
        (63, Color::Index(196), Color::Rgb(1, 2, 3))
    );
    assert_eq!(pen("\x1b[31;44m\x1b[0m"), Pen::default());
    assert_eq!(pen("\x1b[31;44m\x1b[m"), Pen::default());
    assert_eq!(
        pen("\x1b[95;104m"),
        Pen {
            fg: Color::Index(13),
            bg: Color::Index(12),
            attrs: 0
        }
    );
    for bad in [
        "\x1b[38m",
        "\x1b[38;5m",
        "\x1b[38;5;256m",
        "\x1b[38;2;1;2m",
        "\x1b[38;9;1m",
        "\x1b[2m",
        "\x1b[4:3m",
    ] {
        assert_eq!(after(4, 1, bad).unknown(), 1, "{bad:?}");
    }
    // Erased cells take the background, nothing else.
    let s = after(4, 1, "abcd\x1b[4;45m\x1b[1;3H\x1b[K");
    assert_eq!(
        s.rows()[0].cells()[2],
        Pen {
            bg: Color::Index(5),
            ..Pen::default()
        }
        .blank()
    );
    assert_eq!(text(&s), ["ab"]);
}

#[test]
fn modes_title_and_what_is_heard() {
    let mut s = Screen::blank(4, 1);
    let mut heard = Vec::new();
    s.feed(
        "\x07\x1b[?25l\x1b[?1002h\x1b[?1006h\x1b[?2004;1004h\x1b[?5h\x1b]0;T\u{e9}\x07\x1b]1;icon\x07\x1b]52;c;aGk=\x07\x1b]52;c;?\x07"
            .as_bytes(),
        &mut |h| heard.push(format!("{h:?}")),
    );
    assert_eq!(heard, ["Bell", "Clipboard(\"aGk=\")"]);
    let m = Modes {
        reverse: true,
        cursor: false,
        focus: true,
        paste: true,
        mouse: 1002,
        mouse_form: 1006,
    };
    assert_eq!((s.modes(), s.title()), (m, Some("T\u{e9}")));
    feed(&mut s, "\x1b[?1003l\x1b[?1015l");
    assert_eq!(s.modes(), m, "only the one that is on goes off");
    feed(
        &mut s,
        "\x1b[?1003l\x1b[?1002l\x1b[?1001l\x1b[?1000l\x1b[?1006l\x1b[?25h\x1b[?5l\x1b[?2004l\x1b[?1004l",
    );
    assert_eq!((s.modes(), s.unknown()), (Modes::default(), 0));
    feed(
        &mut s,
        &format!("\x1b]2;{}\x07", "\u{e9}".repeat(MAX_TITLE)),
    );
    assert_eq!(s.title().map(str::len), Some(MAX_TITLE));
}

/// Nothing outside the list does anything, and each is counted.
#[test]
fn a_closed_list() {
    for bad in [
        "\x1b[?1049h",
        "\x1b[?1h",
        "\x1b[4h",
        "\x1b[6n",
        "\x1b[c",
        "\x1b[3J",
        "\x1b[1K",
        "\x1b[L",
        "\x1bM",
        "\x1bc",
        "\t",
        "\x0e",
        "\x7f",
        "\x1b]8;;http://x\x07",
        "\x1b]7;file://h/\x07",
        "\x1b]52;p;aGk=\x07",
        "\x1b]0;t\x1b\\",
        "\x1b]0;open",
        "\x1b[31",
        "\x1b",
        "\x1b[>c",
        "\x1b[ q",
        "\u{85}",
        "\x18",
        "\x1bP1$r",
    ] {
        let mut s = after(8, 2, "ab");
        let before = (s.cursor(), s.modes(), s.title().map(str::to_owned));
        s.feed(bad.as_bytes(), &mut |h| panic!("{bad:?} said {h:?}"));
        assert!(s.unknown() >= 1, "{bad:?}");
        assert_eq!(
            (s.modes(), s.title().map(str::to_owned)),
            (before.1, before.2),
            "{bad:?}"
        );
    }
    // A ZMODEM header is text and two unknown controls: there is nobody behind this screen to start a transfer.
    assert_eq!(
        text(&after(30, 1, "**\x18B00000000000000")),
        ["**B00000000000000"]
    );
    let s = {
        let mut s = Screen::blank(4, 1);
        s.feed(b"a\xffb\xc3", &mut |_| {});
        s
    };
    assert_eq!(
        (text(&s)[0].as_str(), s.unknown()),
        ("a\u{fffd}b\u{fffd}", 2)
    );
}

#[test]
fn kept_and_put_back() {
    let mut s = after(6, 3, "\x1b[31mone\r\n漢e\u{301}\x1b]0;t\x07\x1b[?1000h");
    let mut kept = Frame::default();
    s.keep(&mut kept);
    let (rows, rest) = (s.rows.clone(), s.rest.clone());
    assert_eq!(s.changed(&kept).count(), 0);
    feed(&mut s, "x");
    assert_eq!(s.changed(&kept).map(|(y, _)| y).collect::<Vec<_>>(), [1]);
    feed(
        &mut s,
        "\x1b[2J\x1b[?1000l\x1b[?5h\x1b]0;other\x07\n\n\n\x1b[0m",
    );
    s.size(3, 9);
    assert_eq!(s.changed(&kept).count(), 9);
    s.put_back(&kept);
    assert_eq!((&s.rows, &s.rest), (&rows, &rest));
    assert_eq!(s.changed(&kept).count(), 0);
    // Modes and title outlive a new size, cells and pen don't.
    s.size(4, 1);
    assert_eq!(
        (s.modes().mouse, s.title(), s.pen(), text(&s)),
        (1000, Some("t"), Pen::default(), vec![String::new()])
    );
}

/// A session as its instructions came, with the rules of `client.rs` for screens.
struct Replay {
    screen: Screen,
    frames: Frames,
    steps: usize,
    restored: usize,
    lost: usize,
}

impl Replay {
    fn new() -> Replay {
        let mut screen = Screen::blank(80, 24);
        let frames = Frames::new(&mut screen);
        Replay {
            screen,
            frames,
            steps: 0,
            restored: 0,
            lost: 0,
        }
    }

    fn step(&mut self, from: u64, to: u64, drop_before: u64, diff: &[u8]) {
        if to <= self.frames.newest() {
            return;
        }
        let Some((base, back)) = self.frames.get(from) else {
            self.lost += 1;
            return;
        };
        if back > 0 {
            self.screen.put_back(base);
            self.restored += 1;
        }
        for p in Parts::check(diff).expect("a real server's diff").iter() {
            match p {
                crate::wire::Part::Size(c, r) => self.screen.size(c, r),
                crate::wire::Part::Bytes(b) => self.screen.feed(b, &mut |_| {}),
                crate::wire::Part::EchoAck(_) => {}
            }
        }
        self.screen.end_step();
        self.steps += 1;
        self.frames.add(to, drop_before, &mut self.screen);
    }
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

/// W 9: every datagram of the recorded sessions opens, says what the probe read, and the screens come out right.
#[test]
fn recorded_datagrams() {
    let data = include_str!("../../testdata/captures.txt");
    let (mut datagrams, mut instructions) = (0, 0);
    for session in data.split("\nsession ").skip(1) {
        let mut lines = session.lines();
        let name = lines.next().unwrap();
        let key = lines.next().unwrap().strip_prefix("test-key ").unwrap();
        let key = || SessionKey::from_text(key.as_bytes()).unwrap();
        // The client's channel opens what the server sent, and the other way round.
        let mut ways = [Channel::server(&key()), Channel::client(key())]
            .map(|c| (c, Pieces::default(), Inflater::default()));
        let mut replay = Replay::new();
        let mut whole = (0, String::new());
        for line in lines.filter(|l| !l.is_empty()) {
            let f: Vec<&str> = line.split(' ').collect();
            if f[0] == "=" {
                let n: Vec<u64> = f[1..5].iter().map(|n| n.parse().unwrap()).collect();
                let diff = if f[5] == "-" { Vec::new() } else { unhex(f[5]) };
                let (_, pieces, inflater) = &mut ways[whole.0];
                let message = inflater.run(pieces.whole()).unwrap();
                let i = Instruction::read(message).unwrap();
                let want = Instruction {
                    version: VERSION,
                    from: n[0],
                    to: n[1],
                    ack: n[2],
                    drop_before: n[3],
                    diff: &diff,
                };
                assert_eq!(i, want, "{name}: {}", whole.1);
                Parts::check(i.diff).unwrap();
                instructions += 1;
                if whole.0 == 1 {
                    replay.step(i.from, i.to, i.drop_before, i.diff);
                }
                continue;
            }
            let n: Vec<u64> = f[1..8].iter().map(|n| n.parse().unwrap()).collect();
            let way = usize::from(f[0] == "C");
            let mut packet = unhex(f[8]);
            assert_eq!(packet[..8], (n[0] | (way as u64) << 63).to_be_bytes());
            let opened = ways[way]
                .0
                .open(&mut packet)
                .unwrap_or_else(|e| panic!("{name} {line}: {e:?}"));
            assert!(opened.fresh);
            let (head, body) = Head::read(opened.plain).unwrap();
            let time = |t: u64| Some(t as u16).filter(|t| *t != u16::MAX);
            let want = Head {
                time: time(n[1]),
                reply: time(n[2]),
                id: n[3],
                piece: n[4] as u16,
                last: n[5] == 1,
            };
            assert_eq!(head, want, "{name}: {line}");
            let added = ways[way].1.add(&head, body);
            assert_eq!(added == Added::Complete, head.last, "{name}: {line}");
            whole = (way, line.chars().take(60).collect());
            datagrams += 1;
        }
        assert_eq!((replay.screen.unknown(), replay.lost), (0, 0), "{name}");
        let t = text(&replay.screen);
        let first: Vec<&str> = t
            .iter()
            .map(String::as_str)
            .filter(|l| !l.is_empty())
            .collect();
        match name.split(' ').next().unwrap() {
            "shell-new" | "shell-old" => {
                assert_eq!(first, ["$ echo hi", "hi", "$ exit", "exit"], "{name}")
            }
            "client-ends-new" | "client-ends-old" => assert_eq!(first, [""; 0]),
            "colours" => {
                assert_eq!(t.last().map(|l| l.trim()), Some("end"), "{t:?}");
                assert_eq!(replay.screen.title(), Some("title"));
                let m = replay.screen.modes();
                assert_eq!((m.paste, m.mouse, m.mouse_form), (true, 1002, 1006));
            }
            "fragments" => assert!(replay.steps > 2 && first.len() >= 10, "{t:?}"),
            "older-state" => {
                let all = t.concat();
                assert!(replay.restored > 0, "it is about this");
                assert!(
                    all.contains("one") && all.contains("two") && all.contains("three"),
                    "{t:?}"
                );
            }
            other => panic!("{other}?"),
        }
    }
    assert_eq!((datagrams, instructions > 170), (187, true));
}

/// How many columns the servers gave 60,288 characters (`widthapp.py`; one column when not listed). Hosts disagree with
/// each other, so we can't be right for all; this notices when a new `unicode-width` moves away from them.
#[test]
fn widths_beside_the_servers() {
    let table = |t: &'static str| {
        t.lines().map(|l| {
            let (range, w) = l.split_once(' ').unwrap();
            let (a, b) = range.split_once('-').unwrap();
            let n = |t| u32::from_str_radix(t, 16).unwrap();
            (n(a)..=n(b), w.parse::<usize>().unwrap())
        })
    };
    let tables = [
        include_str!("../../testdata/widths-new.txt"),
        include_str!("../../testdata/widths-old.txt"),
    ];
    let tables = tables.map(|t| table(t).collect::<Vec<_>>());
    let asked = (0xa0..0xd800)
        .chain(0xf900..0x10200)
        .chain(0x1f000..0x1fb00)
        .chain(0x20000..0x20010)
        .chain(0xe0100..0xe0110);
    let (mut n, mut neither, mut other) = (0, 0, [0, 0]);
    for c in asked.filter_map(char::from_u32) {
        let ours = width(c);
        let theirs = [0, 1].map(|i| {
            let r = tables[i].iter().find(|(r, _)| r.contains(&u32::from(c)));
            r.map_or(1, |r| r.1)
        });
        n += 1;
        for i in [0, 1] {
            other[i] += usize::from(theirs[i] != ours);
        }
        if !theirs.contains(&ours) {
            neither += 1;
        }
    }
    println!(
        "{n} characters, not as the new one {}, the old one {}, both {}",
        other[0], other[1], neither
    );
    assert_eq!(n, 60_288);
    // Nearly all of these aren't characters yet: the servers give them no column.
    assert!(other[0] <= 1_948 && other[1] <= 2_850 && neither <= 1_944);
}

/// What a cell looks like.
type Look = (char, Vec<char>, Pen, Part);

/// What shows of a cell: a blank has no weight, slant or text colour.
fn look(s: &Screen) -> Vec<Vec<Look>> {
    let row = |r: &Arc<Row>| {
        let cell = |(x, c): (usize, &Cell)| {
            let mut pen = c.pen;
            let ch = if c.ch == '\u{a0}' { ' ' } else { c.ch };
            if ch == ' ' && !c.marked {
                pen.attrs &= attr::UNDERLINE | attr::INVERSE;
                if pen.attrs == 0 {
                    pen.fg = Color::Own;
                }
            }
            (ch, r.marks(x).collect(), pen, c.part)
        };
        r.cells().iter().enumerate().map(cell).collect()
    };
    s.rows().iter().map(row).collect()
}

/// Sessions of real servers with random traffic, loss and delay, as their instructions reached the probe
/// (`t_model.py` with TAPES set). At the end the window gets one more row, and the server paints everything anew: that
/// picture must be ours. Returns steps, restored.
fn tape(name: &str, packed: &[u8]) -> (usize, usize) {
    let mut inflater = Inflater::default();
    let data = inflater.run([packed].into_iter()).unwrap();
    let mut r = Replay::new();
    let mut before = None;
    let mut at = 0;
    while at < data.len() {
        if data[at] == 1 {
            let s = &r.screen;
            before = Some((look(s), s.modes(), s.pen(), s.cursor(), s.cols()));
            at += 1;
            continue;
        }
        let n =
            |i: usize| u64::from_be_bytes(data[at + 1 + i * 8..at + 9 + i * 8].try_into().unwrap());
        let len = u32::from_be_bytes(data[at + 25..at + 29].try_into().unwrap()) as usize;
        r.step(n(0), n(1), n(2), &data[at + 29..at + 29 + len]);
        at += 29 + len;
    }
    let (mut cells, modes, pen, cursor, cols) = before.expect("a tape has a mark");
    let s = &r.screen;
    assert_eq!(s.unknown(), 0, "{name}");
    assert_eq!(
        (s.cols(), s.rows().len()),
        (cols, cells.len() + 1),
        "{name}: no repaint at the end"
    );
    let mut now = look(s);
    now.pop();
    for (y, (a, b)) in cells.iter_mut().zip(&mut now).enumerate() {
        for (x, (a, b)) in a.iter().zip(b.iter()).enumerate() {
            assert_eq!(a, b, "{name}: column {x}, row {y}");
        }
    }
    assert_eq!(
        (modes, pen, cursor),
        (s.modes(), s.pen(), s.cursor()),
        "{name}"
    );
    (r.steps, r.restored)
}

/// A few of them are kept here; all 240 with `MXQA_MOSH_TAPES=directory`.
#[test]
fn equals_the_servers_repaint() {
    let (mut steps, mut restored) = (0, 0);
    for (name, data) in TAPES {
        let (s, r) = tape(name, data);
        steps += s;
        restored += r;
    }
    assert!(steps > 100 && restored > 50, "{steps} {restored}");
    let Some(dir) = std::env::var_os("MXQA_MOSH_TAPES") else {
        return;
    };
    let (mut runs, mut wrong) = (0, Vec::new());
    for f in std::fs::read_dir(dir).unwrap() {
        let path = f.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let data = std::fs::read(&path).unwrap();
        runs += 1;
        match std::panic::catch_unwind(|| tape(&name, &data)) {
            Ok((s, r)) => {
                steps += s;
                restored += r;
            }
            Err(_) => wrong.push(name),
        }
    }
    println!("{runs} tapes, {steps} steps, {restored} put back, wrong: {wrong:?}");
    assert!(runs > 0 && wrong.is_empty());
}

/// Version, percent lost each way, milliseconds one way, seed.
const TAPES: [(&str, &[u8]); 8] = [
    (
        "new-0-0-3",
        include_bytes!("../../testdata/tapes/new-0-0-3.z"),
    ),
    (
        "new-10-20-1",
        include_bytes!("../../testdata/tapes/new-10-20-1.z"),
    ),
    (
        "new-30-50-1",
        include_bytes!("../../testdata/tapes/new-30-50-1.z"),
    ),
    (
        "new-50-100-4",
        include_bytes!("../../testdata/tapes/new-50-100-4.z"),
    ),
    (
        "old-0-0-5",
        include_bytes!("../../testdata/tapes/old-0-0-5.z"),
    ),
    (
        "old-10-20-2",
        include_bytes!("../../testdata/tapes/old-10-20-2.z"),
    ),
    (
        "old-30-200-9",
        include_bytes!("../../testdata/tapes/old-30-200-9.z"),
    ),
    (
        "old-50-100-11",
        include_bytes!("../../testdata/tapes/old-50-100-11.z"),
    ),
];
