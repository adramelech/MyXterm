//! The redirection channel against a scripted server, with a scripted app and with the app's real file code
//! (`myxterm-rdp-folders`) over a throw-away folder. Not a real Windows server: that is the hand test's.

use super::*;
use myxterm_rdp::folders::{Asked, Assembler};
use myxterm_rdp::proto::Command;
use myxterm_rdp_folders::{Env, Folders, Spec, open_all};
use myxterm_remote_display::side::Side as _;

const NOTIFY: u32 = 2;

/// The server's side of one connection. File numbers and completions are the caller's.
struct Server {
    shared: Shared,
    drives: Drives,
    app: Assembler,
    /// Every state the app was told.
    states: Vec<FolderState>,
    resets: usize,
    given_up: Vec<u8>,
}

fn u32s(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn io(device: u32, file: u32, id: u32, major: u32, minor: u32, body: &[u8]) -> Vec<u8> {
    [
        b"rDRI".to_vec(),
        u32s(&[device, file, id, major, minor]),
        body.to_vec(),
    ]
    .concat()
}

fn create(
    device: u32,
    id: u32,
    path: &str,
    access: u32,
    disposition: u32,
    options: u32,
) -> Vec<u8> {
    let path = utf16(path);
    let mut b = u32s(&[
        access,
        0,
        0,
        0x80,
        7,
        disposition,
        options,
        path.len() as u32,
    ]);
    b.extend(path);
    io(device, 0, id, 0, 0, &b)
}

fn read(device: u32, file: u32, id: u32, offset: u64, len: u32) -> Vec<u8> {
    let b = [&len.to_le_bytes()[..], &offset.to_le_bytes(), &[0; 20]].concat();
    io(device, file, id, 3, 0, &b)
}

fn write(device: u32, file: u32, id: u32, offset: u64, data: &[u8]) -> Vec<u8> {
    let b = [
        &(data.len() as u32).to_le_bytes()[..],
        &offset.to_le_bytes(),
        &[0; 20],
        data,
    ]
    .concat();
    io(device, file, id, 4, 0, &b)
}

fn close(device: u32, file: u32, id: u32) -> Vec<u8> {
    io(device, file, id, 2, 0, &[0; 32])
}

fn list(device: u32, file: u32, id: u32, pattern: Option<&str>) -> Vec<u8> {
    let path = pattern.map(utf16).unwrap_or_default();
    let mut b = 3u32.to_le_bytes().to_vec();
    b.push(pattern.is_some().into());
    b.extend((path.len() as u32).to_le_bytes());
    b.extend([0; 23]);
    b.extend(path);
    io(device, file, id, 12, 1, &b)
}

fn query(device: u32, file: u32, id: u32, major: u32, class: u32) -> Vec<u8> {
    let b = [u32s(&[class, 0]), vec![0; 24]].concat();
    io(device, file, id, major, 0, &b)
}

fn set(device: u32, file: u32, id: u32, class: u32, buffer: &[u8]) -> Vec<u8> {
    let b = [
        u32s(&[class, buffer.len() as u32]),
        vec![0; 24],
        buffer.to_vec(),
    ]
    .concat();
    io(device, file, id, 6, 0, &b)
}

/// An answer: device, completion, status, the rest.
#[derive(Debug, PartialEq)]
struct Done(u32, u32, u32, Vec<u8>);

fn done(m: &[u8]) -> Done {
    assert_eq!(&m[..4], b"rDCI");
    Done(word(m, 4), word(m, 8), word(m, 12), m[16..].to_vec())
}

impl Server {
    fn new(names: &[&str]) -> Server {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let shared = Shared::new(&names, Off::default());
        Server {
            drives: shared.channel(),
            shared,
            app: Assembler::default(),
            states: Vec::new(),
            resets: 0,
            given_up: Vec::new(),
        }
    }

    /// With the handshake done and every drive accepted.
    fn ready(names: &[&str]) -> Server {
        let mut s = Server::new(names);
        s.shake();
        for id in 1..=names.len() as u32 {
            s.send(&[b"rDrd".to_vec(), u32s(&[id, 0])].concat());
        }
        s
    }

    /// The answers to announce, capabilities and logon.
    fn shake(&mut self) -> Vec<Vec<u8>> {
        let mut out = self.send(b"rDnI\x01\0\x0c\0\x34\x12\0\0");
        // General (version 2) and drives.
        let mut caps = b"rDPS\x02\0\0\0\x01\0\x2c\0\x02\0\0\0".to_vec();
        caps.extend(u32s(&[2, 0, 0x000C_0001, 0xFFFF, 0, 7, 0, 0, 0]));
        caps.extend(b"\x04\0\x08\0\x02\0\0\0");
        out.extend(self.send(&caps));
        out.extend(self.send(b"rDCC\x01\0\x0c\0\x34\x12\0\0"));
        out.extend(self.send(b"rDLU"));
        out
    }

    /// One message from the server; what goes back at once.
    fn send(&mut self, m: &[u8]) -> Vec<Vec<u8>> {
        assert!(
            self.drives.process(m).expect("never an error").is_empty(),
            "nothing goes around the queue"
        );
        self.flush().0
    }

    fn flush(&mut self) -> (Vec<Vec<u8>>, Vec<Request>) {
        let (messages, asks, state) = self.shared.flush(0);
        self.states.extend(state);
        let mut requests = Vec::new();
        for a in &asks {
            match self.app.push(a[4], &a[5..]).expect("valid frames") {
                Some(Asked::Request(r)) => requests.push(r),
                Some(Asked::Reset) => self.resets += 1,
                Some(Asked::GiveUp(share)) => self.given_up.push(share),
                None => {}
            }
        }
        let messages = messages
            .iter()
            .map(|m| m.encode_unframed_pdu().unwrap())
            .collect();
        (messages, requests)
    }

    /// The request the app gets for a message, and nothing for the server yet.
    fn asks(&mut self, m: &[u8]) -> Request {
        assert!(self.drives.process(m).unwrap().is_empty());
        let (messages, mut r) = self.flush();
        assert!(messages.is_empty(), "{messages:?}");
        assert_eq!(r.len(), 1);
        r.remove(0)
    }

    fn reply(&mut self, id: u32, result: Result<Answer, Status>) -> Vec<Vec<u8>> {
        self.shared.reply(Reply { id, result });
        self.flush().0
    }
}

#[test]
fn the_server_learns_the_drive_names_and_not_this_computers() {
    let mut s = Server::new(&["Work", "Plans"]);
    let out = s.shake();
    let kinds: Vec<&[u8]> = out.iter().map(|m| &m[..4]).collect();
    assert_eq!(kinds, [&b"rDCC"[..], b"rDNC", b"rDPC", b"rDAD"]);
    let name = String::from_utf16_lossy(
        &out[1][16..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect::<Vec<_>>(),
    );
    assert_eq!(name.trim_end_matches('\0'), "MYXTERM");
    let list = &out[3];
    assert_eq!(word(list, 4), 2, "two devices");
    // RDPDR_DTYP_FILESYSTEM, number, the eight letters DOS shows.
    assert_eq!((word(list, 8), word(list, 12)), (8, 1));
    assert_eq!(&list[16..20], b"Work");
    assert_eq!(s.states, []);
    s.send(&[b"rDrd".to_vec(), u32s(&[1, 0])].concat());
    s.send(&[b"rDrd".to_vec(), u32s(&[2, 0xC000_0022])].concat());
    assert_eq!(s.states, [FolderState::Shared]);
}

#[test]
fn a_server_that_refuses_the_drives_is_told_to_the_person() {
    let mut s = Server::new(&["Work"]);
    s.shake();
    s.send(&[b"rDrd".to_vec(), u32s(&[1, 0xC000_0022])].concat());
    assert_eq!(s.states, [FolderState::Refused]);
}

/// Each kind of request arrives at the app as it was meant, and each answer has the layout of MS-RDPEFS 2.2.1.5 and
/// 2.2.3.4.
#[test]
fn requests_and_answers_keep_their_meaning() {
    let mut s = Server::ready(&["Work", "Plans"]);
    let r = s.asks(&create(2, 70, "\\a\\b.txt", 0x8000_0000, 1, 0x40));
    assert_eq!(r.share, 1);
    let Op::Open(o) = r.op else { panic!() };
    assert_eq!(
        (o.path.as_str(), o.access, o.disposition, o.options),
        ("\\a\\b.txt", 0x8000_0000, 1, 0x40)
    );
    let out = s.reply(
        r.id,
        Ok(Answer::Opened {
            file: 9,
            how: How::Opened,
        }),
    );
    assert_eq!(done(&out[0]), Done(2, 70, 0, vec![9, 0, 0, 0, 1]));

    // A read in two pieces is one answer.
    let far = 5 << 32;
    let r = s.asks(&read(2, 9, 71, far, 6));
    assert!(matches!(r.op, Op::Read { file: 9, offset, len: 6 } if offset == far));
    let part = |b: &[u8], more| {
        Ok(Answer::Data {
            bytes: b.to_vec(),
            more,
        })
    };
    assert!(s.reply(r.id, part(b"abc", true)).is_empty());
    let out = s.reply(r.id, part(b"de", false));
    assert_eq!(done(&out[0]), Done(2, 71, 0, b"\x05\0\0\0abcde".to_vec()));

    let r = s.asks(&write(2, 9, 72, far, b"new"));
    assert!(
        matches!(&r.op, Op::Write { file: 9, offset, data } if *offset == far && data[..] == *b"new")
    );
    let out = s.reply(r.id, Ok(Answer::Written(3)));
    assert_eq!(done(&out[0]), Done(2, 72, 0, vec![3, 0, 0, 0, 0]));

    let r = s.asks(&query(2, 9, 73, 5, 5));
    assert!(matches!(r.op, Op::Info { file: 9 }));
    let meta = Meta {
        size: far,
        directory: true,
        ..Default::default()
    };
    let out = s.reply(r.id, Ok(Answer::Info(meta)));
    let Done(2, 73, 0, b) = done(&out[0]) else {
        panic!()
    };
    // Length, room taken, size, links, no delete pending, a folder.
    assert_eq!(word(&b, 0) as usize, b.len() - 4);
    assert_eq!(b[12..20], far.to_le_bytes());
    assert_eq!(b[24..26], [0, 1]);

    let r = s.asks(&list(2, 9, 74, Some("\\a\\*")));
    assert!(matches!(&r.op, Op::List { pattern: Some(p), .. } if p == "\\a\\*"));
    let out = s.reply(r.id, Ok(Answer::Entry(None)));
    assert_eq!(done(&out[0]).2, Status::NO_SUCH_FILE.0);
    let r = s.asks(&list(2, 9, 75, None));
    assert!(matches!(r.op, Op::List { pattern: None, .. }));
    let out = s.reply(r.id, Ok(Answer::Entry(None)));
    assert_eq!(done(&out[0]).2, Status::NO_MORE_FILES.0);

    let r = s.asks(&set(2, 9, 76, 20, &7u64.to_le_bytes()));
    assert!(matches!(r.op, Op::SetEnd { file: 9, size: 7 }));
    let out = s.reply(r.id, Ok(Answer::Done));
    assert_eq!(done(&out[0]), Done(2, 76, 0, vec![8, 0, 0, 0]));
    let rename = [
        &[1, 0][..],
        &(utf16("\\c").len() as u32).to_le_bytes(),
        &utf16("\\c"),
    ]
    .concat();
    let r = s.asks(&set(2, 9, 77, 10, &rename));
    assert!(matches!(&r.op, Op::Rename { file: 9, path, replace: true } if path == "\\c"));
    s.reply(r.id, Err(Status::ACCESS_DENIED));
    let r = s.asks(&set(2, 9, 78, 13, &[]));
    assert!(matches!(r.op, Op::SetDelete { file: 9, on: true }));
    s.reply(r.id, Ok(Answer::Done));

    // Every class of volume question gets an answer.
    for (n, class) in [1u32, 3, 4, 5, 7].into_iter().enumerate() {
        let id = 80 + n as u32;
        let r = s.asks(&query(2, 9, id, 10, class));
        let out = s.reply(
            r.id,
            Ok(Answer::Volume {
                total: 8 << 30,
                free: 4 << 30,
                read_only: true,
            }),
        );
        let Done(2, got, 0, b) = done(&out[0]) else {
            panic!("{class}")
        };
        assert_eq!((got, word(&b, 0) as usize), (id, b.len() - 4), "{class}");
    }

    let r = s.asks(&close(2, 9, 90));
    assert!(matches!(r.op, Op::Close { file: 9 }));
    let out = s.reply(r.id, Ok(Answer::Done));
    assert_eq!(done(&out[0]), Done(2, 90, 0, vec![0; 5]));
}

/// Two hundred requests for news about a folder leave no trace: a read behind them goes through.
#[test]
fn requests_for_news_end_in_the_helper() {
    let mut s = Server::ready(&["Work"]);
    let news = [&[1u8][..], &0x1Fu32.to_le_bytes(), &[0; 27]].concat();
    for id in 0..200 {
        assert!(s.send(&io(1, 1, id, 12, NOTIFY, &news)).is_empty());
    }
    let r = s.asks(&read(1, 1, 500, 0, 10));
    assert!(matches!(r.op, Op::Read { .. }));
}

#[test]
fn what_nobody_supports_is_an_error_and_never_silence() {
    let mut s = Server::ready(&["Work"]);
    // FSCTL_GET_REPARSE_POINT, "set security", "query security", a class of information nobody knows.
    let control = [u32s(&[0, 0, 0x0009_00A8]), vec![0; 20]].concat();
    for m in [
        io(1, 1, 7, 14, 0, &control),
        query(1, 1, 7, 0x14, 1),
        query(1, 1, 7, 5, 77),
        query(1, 1, 7, 10, 77),
        set(1, 1, 7, 40, b"x"),
        // No such major function.
        io(1, 1, 7, 0x55, 0, &[0; 32]),
    ] {
        let out = s.send(&m);
        assert_eq!(out.len(), 1, "{m:?}");
        let d = done(&out[0]);
        assert_eq!((d.0, d.1), (1, 7));
        assert!(d.2 >= 0xC000_0000, "{d:?}");
    }
    assert_eq!(s.states, [FolderState::Shared]);
}

/// Lengths a server only claims cost nothing.
#[test]
fn claimed_lengths_are_refused_before_anything_is_copied() {
    let mut s = Server::ready(&["Work"]);
    let mut huge = write(1, 1, 7, 0, b"few");
    huge[24..28].copy_from_slice(&(512u32 << 20).to_le_bytes());
    let mut path = create(1, 7, "\\a", 1, 1, 0);
    path[52..56].copy_from_slice(&u32::MAX.to_le_bytes());
    let long = "\\a".repeat(MAX_PATH);
    let much = write(1, 1, 7, 0, &vec![1; MAX_TRANSFER as usize + 1]);
    for (m, status) in [
        (huge, Status::INVALID_PARAMETER),
        (much, Status::INVALID_PARAMETER),
        (path, Status::OBJECT_NAME_INVALID),
        (create(1, 7, &long, 1, 1, 0), Status::OBJECT_NAME_INVALID),
        (list(1, 1, 7, Some(&long)), Status::OBJECT_NAME_INVALID),
        (
            read(1, 1, 7, 0, MAX_TRANSFER + 1),
            Status::INVALID_PARAMETER,
        ),
        (read(1, 1, 7, 0, u32::MAX), Status::INVALID_PARAMETER),
    ] {
        let out = s.send(&m);
        let d = done(&out[0]);
        assert_eq!((d.0, d.1, d.2), (1, 7, status.0));
    }
}

/// Changed, cut and random messages: an answer or nothing, never an error to the session, never a panic; a broken file
/// request doesn't even end the sharing.
#[test]
fn hostile_messages_stay_in_the_channel() {
    let good = [
        create(1, 1, "\\a\\b", 0x8000_0000, 1, 0),
        read(1, 1, 2, 0, 100),
        write(1, 1, 3, 0, b"data"),
        close(1, 1, 4),
        list(1, 1, 5, Some("\\*")),
        query(1, 1, 6, 5, 4),
        query(1, 1, 7, 10, 3),
        set(1, 1, 8, 4, &[0; 36]),
        io(1, 1, 9, 17, 0, &[2; 64]),
    ];
    let mut n: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        n ^= n << 13;
        n ^= n >> 7;
        n ^= n << 17;
        n as usize
    };
    let mut s = Server::ready(&["Work"]);
    for round in 0..20_000 {
        let mut m = good[next() % good.len()].clone();
        match round % 3 {
            0 => {
                let at = 4 + next() % (m.len() - 4);
                m[at] = next() as u8;
            }
            1 => m.truncate(IO_HEADER + next() % (m.len() - IO_HEADER)),
            _ => {
                for _ in 0..8 {
                    let at = 4 + next() % (m.len() - 4);
                    m[at] = next() as u8;
                }
            }
        }
        assert!(s.drives.process(&m).unwrap().is_empty());
        let (_, requests) = s.flush();
        for r in requests {
            s.shared.reply(Reply {
                id: r.id,
                result: Err(Status::ACCESS_DENIED),
            });
        }
    }
    assert_eq!(s.states, [FolderState::Shared]);
    // Anything at all, in the handshake too.
    for _ in 0..5_000 {
        let mut s = Server::new(&["Work"]);
        for _ in 0..3 {
            let mut m: Vec<u8> = (0..next() % 80).map(|_| next() as u8).collect();
            let head = [
                &b"rDnI"[..],
                b"rDPS",
                b"rDCC",
                b"rDLU",
                b"rDrd",
                b"rDRI",
                b"RPCP",
            ];
            for (a, b) in m.iter_mut().zip(head[next() % head.len()]) {
                *a = *b;
            }
            assert!(s.drives.process(&m).unwrap().is_empty());
        }
    }
}

/// An error outside a file request ends the sharing and only that; the app closes its files.
#[test]
fn a_broken_channel_ends_the_sharing_only() {
    let mut s = Server::ready(&["Work"]);
    let open = s.asks(&create(1, 1, "\\a", 1, 1, 0));
    let out = s.send(b"rDPS\x01\0\0\0\x01\0\x02\0\x02\0\0\0");
    assert_eq!(done(&out[0]), Done(1, 1, Status::CANCELLED.0, vec![0; 5]));
    assert_eq!(&out[1][..4], b"rDMD", "the drive is withdrawn");
    assert_eq!(s.states, [FolderState::Shared, FolderState::Broken]);
    assert_eq!(s.resets, 1);
    assert!(s.send(&read(1, 1, 2, 0, 1)).is_empty());
    assert!(s.reply(open.id, Ok(Answer::Done)).is_empty());
}

#[test]
fn a_folder_that_doesnt_answer_gets_an_error_and_holds_up_no_other() {
    let mut s = Server::ready(&["Gone", "Work"]);
    let start = Instant::now();
    let open = s.asks(&create(1, 1, "\\a", 1, 1, 0));
    for id in 2..2 + ACTIVE as u32 {
        assert!(s.send(&query(1, 1, id, 5, 4)).is_empty());
    }
    let r = s.asks(&read(2, 1, 50, 0, 4));
    assert_eq!(r.share, 1);
    assert_eq!(s.reply(r.id, Err(Status::ACCESS_DENIED)).len(), 1);
    let due = s.shared.deadline().unwrap();
    assert!(due >= start + TIMEOUT);
    s.shared.expire(due - Duration::from_millis(1));
    assert!(s.flush().0.is_empty());
    s.shared.expire(due);
    let (out, _) = s.flush();
    assert_eq!(out.len(), 1 + ACTIVE);
    assert!(out.iter().all(|m| done(m).2 == Status::IO_TIMEOUT.0));
    assert_eq!(s.shared.deadline(), None, "nothing is waited for: no timer");
    assert_eq!(s.given_up, [0], "the app is told, for this folder only");
    // The file that opened after all is closed: the server doesn't know it.
    s.shared.reply(Reply {
        id: open.id,
        result: Ok(Answer::Opened {
            file: 33,
            how: How::Opened,
        }),
    });
    let (out, asks) = s.flush();
    assert!(out.is_empty());
    assert!(matches!(
        asks[..],
        [Request {
            op: Op::Close { file: 33 },
            share: 0,
            ..
        }]
    ));
}

/// R2 S9: one unit more than the pipe takes, without the terminator that would explain it, is the server's own error and
/// not the helper's end.
#[test]
fn a_path_one_unit_too_long_is_refused_here() {
    let mut s = Server::ready(&["Work"]);
    let cut = |mut m: Vec<u8>, length_at: usize| {
        m.truncate(m.len() - 2);
        let n = word(&m, length_at) - 2;
        m[length_at..length_at + 4].copy_from_slice(&n.to_le_bytes());
        m
    };
    let path = |n: usize| format!("\\{}", "a".repeat(n - 1));
    let (long, fits) = (path(MAX_PATH + 1), path(MAX_PATH));
    for (id, m) in [
        (1, cut(create(1, 1, &long, 1, 1, 0), 24 + 28)),
        (2, cut(list(1, 1, 2, Some(&long)), 24 + 5)),
    ] {
        assert!(s.drives.process(&m).unwrap().is_empty());
        let (out, asks) = s.flush();
        assert!(asks.is_empty());
        let d = done(&out[0]);
        assert_eq!((d.1, d.2), (id, Status::OBJECT_NAME_INVALID.0));
    }
    s.asks(&create(1, 3, &fits, 1, 1, 0));
    s.asks(&list(1, 1, 4, Some(&fits)));
}

#[test]
fn requests_beyond_the_limits_wait_and_then_fail() {
    let mut s = Server::ready(&["Work"]);
    let mut with_the_app = 0;
    let mut refused = 0;
    for id in 0..200 {
        s.drives.process(&query(1, 1, id, 5, 4)).unwrap();
        let (out, asks) = s.flush();
        with_the_app += asks.len();
        refused += out.len();
    }
    assert_eq!((with_the_app, refused), (ACTIVE, 200 - ACTIVE - WAITING));

    // Bytes: large reads one after the other, the rest waits.
    let mut s = Server::ready(&["Work"]);
    let mut asked = Vec::new();
    for id in 0..8 {
        s.drives.process(&read(1, 1, id, 0, 3 << 20)).unwrap();
        asked.extend(s.flush().1);
    }
    assert_eq!(asked.len(), 1);
    // And no new ones while the line has too much.
    s.shared.reply(Reply {
        id: asked[0].id,
        result: Err(Status::ACCESS_DENIED),
    });
    let first = s.shared.flush(UNSENT + 1).1.len();
    assert_eq!(first, 1, "it was given on with the answer");
    let writes: Vec<Vec<u8>> = (0..8)
        .map(|id| write(1, 1, 20 + id, 0, &vec![0; 3 << 20]))
        .collect();
    let refused: usize = writes.iter().map(|w| s.send(w).len()).sum();
    assert_eq!(refused, 7, "one waits, more bytes are not kept");
}

#[test]
fn stopping_answers_what_is_open_withdraws_the_drives_and_stays() {
    let mut s = Server::ready(&["Work", "Plans"]);
    s.asks(&read(1, 1, 5, 0, 10));
    s.shared.off.set();
    assert!(s.shared.stopped());
    s.drives.stop();
    let (out, _) = s.flush();
    assert_eq!(done(&out[0]), Done(1, 5, Status::CANCELLED.0, vec![0; 4]));
    let removed: Vec<u32> = out[1..]
        .iter()
        .map(|m| {
            assert_eq!(&m[..4], b"rDMD");
            word(m, 8)
        })
        .collect();
    assert_eq!(removed, [1, 2]);
    assert_eq!(s.states, [FolderState::Shared, FolderState::Stopped]);
    assert_eq!(s.resets, 1);
    assert!(s.send(&create(1, 9, "\\a", 1, 1, 0)).is_empty());
    // A handover to another server: no drive is announced.
    s.drives = s.shared.channel();
    let out = s.shake();
    assert_eq!(out.last().map(|m| m.as_slice()), Some(&b"rDAD\0\0\0\0"[..]));
}

/// The server starts again (or another one takes over): the app closes what the old one had open, late answers go
/// nowhere.
#[test]
fn a_new_connection_starts_clean() {
    let mut s = Server::ready(&["Work"]);
    let old = s.asks(&read(1, 1, 5, 0, 10));
    s.drives = s.shared.channel();
    s.shake();
    assert_eq!(s.resets, 1);
    assert_eq!(s.states, [FolderState::Shared, FolderState::Waiting]);
    assert!(s.reply(old.id, Err(Status::ACCESS_DENIED)).is_empty());
    let new = s.asks(&read(1, 1, 5, 0, 10));
    assert_ne!(new.id, old.id);
}

#[test]
fn bulk_goes_out_in_whole_packets_and_small_slices() {
    let packet = |n: usize, fill: u8| {
        let mut p = vec![fill; n];
        p[..4].copy_from_slice(&[3, 0, (n >> 8) as u8, n as u8]);
        p
    };
    let mut b = Bulk::default();
    let mut all = Vec::new();
    for i in 0..3000u32 {
        let p = packet(20 + (i as usize * 37) % 1600, i as u8);
        all.extend_from_slice(&p);
        b.push(&p);
    }
    let mut got = Vec::new();
    while !b.is_empty() {
        let s = b.next().to_vec();
        assert!(!s.is_empty() && s.len() <= SLICE);
        got.extend_from_slice(&s);
        // A copy that never pauses doesn't pile up what was sent.
        if got.len() < 40 << 20 {
            let p = packet(1600, 7);
            all.extend_from_slice(&p);
            b.push(&p);
            b.push(&p);
            all.extend_from_slice(&p);
            assert!(b.bytes.len() < 48 << 20);
        }
        if all.len() > 24 << 20 {
            break;
        }
    }
    while !b.is_empty() {
        got.extend_from_slice(b.next());
    }
    assert!(got == all);
    // A larger packet than a slice still goes, alone.
    b.push(&packet(9000, 1));
    b.push(&packet(20, 1));
    assert_eq!((b.next().len(), b.next().len()), (9000, 20));
}

/// The server's bytes against the app's real file code, over the pipe's own frames.
struct Real {
    s: Server,
    app: Folders,
    id: u32,
}

impl Real {
    fn new(shares: &[(&std::path::Path, bool)]) -> Real {
        let specs: Vec<Spec> = shares
            .iter()
            .map(|(p, changes)| Spec {
                path: p.to_path_buf(),
                changes: *changes,
            })
            .collect();
        let opened: Vec<_> = open_all(&specs, &Env::default(), Duration::from_secs(10))
            .into_iter()
            .map(|r| r.unwrap_or_else(|_| panic!("the test's folder opens")))
            .collect();
        let names: Vec<&str> = opened.iter().map(|o| o.name.as_str()).collect();
        Real {
            s: Server::ready(&names),
            app: Folders::new(opened),
            id: 100,
        }
    }

    /// One request to its answer: status and body.
    fn ask(&mut self, m: impl FnOnce(u32) -> Vec<u8>) -> (Status, Vec<u8>) {
        self.id += 1;
        let id = self.id;
        self.s.drives.process(&m(id)).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let (out, asks, _) = self.s.shared.flush(0);
            if let Some(m) = out.first() {
                assert_eq!(out.len(), 1);
                let d = done(&m.encode_unframed_pdu().unwrap());
                assert_eq!(d.1, id);
                return (Status(d.2), d.3);
            }
            for a in &asks {
                self.app.event(a[4], &a[5..]).unwrap();
            }
            while let Some(f) = self.app.take() {
                let Ok(Command::Folder(r)) = Command::decode(f[4], &f[5..]) else {
                    panic!("an answer")
                };
                self.s.shared.reply(r);
            }
            assert!(Instant::now() < until, "no answer");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn open(
        &mut self,
        device: u32,
        path: &str,
        access: u32,
        how: u32,
        options: u32,
    ) -> Result<u32, Status> {
        let (st, b) = self.ask(|id| create(device, id, path, access, how, options));
        if st == Status::OK {
            Ok(word(&b, 0))
        } else {
            Err(st)
        }
    }
}

const READ: u32 = 0x8000_0000;
const WRITE: u32 = 0x4000_0000;
const DELETE: u32 = 0x0001_0000;
const OPEN: u32 = 1;
const CREATE: u32 = 2;
const FOLDER: u32 = 1;

/// A new folder of the kind that can be shared with changes: Windows' own one for temporary files is among the settings (AppData).
fn ordinary() -> tempfile::TempDir {
    if cfg!(windows) {
        let exe = std::env::current_exe().unwrap();
        tempfile::tempdir_in(exe.parent().unwrap()).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

#[test]
fn a_server_works_with_files_in_a_writable_folder() {
    if !myxterm_rdp_folders::SUPPORTED {
        return;
    }
    let dir = ordinary();
    std::fs::write(dir.path().join("old.txt"), b"old").unwrap();
    let mut r = Real::new(&[(dir.path(), true)]);
    // More than one piece on the pipe.
    let data: Vec<u8> = (0..700_000u32).map(|i| (i * 7) as u8).collect();
    let f = r
        .open(1, "\\new.bin", READ | WRITE | DELETE, CREATE, 0)
        .unwrap();
    assert_eq!(r.ask(|id| write(1, f, id, 0, &data)).0, Status::OK);
    let (st, b) = r.ask(|id| read(1, f, id, 0, 1 << 20));
    assert_eq!((st, word(&b, 0) as usize), (Status::OK, data.len()));
    assert!(b[4..] == data);
    let name = utf16("\\moved.bin");
    let rename = [&[0, 0][..], &(name.len() as u32).to_le_bytes(), &name].concat();
    assert_eq!(r.ask(|id| set(1, f, id, 10, &rename)).0, Status::OK);
    assert_eq!(r.ask(|id| close(1, f, id)).0, Status::OK);
    assert!(std::fs::read(dir.path().join("moved.bin")).unwrap() == data);

    let top = r.open(1, "\\", READ, OPEN, FOLDER).unwrap();
    let mut seen = Vec::new();
    let mut pattern = Some("\\*");
    loop {
        let (st, b) = r.ask(|id| list(1, top, id, pattern.take()));
        if st == Status::NO_MORE_FILES {
            break;
        }
        assert_eq!(st, Status::OK);
        let len = word(&b, 4 + 60) as usize;
        let at = 4 + 93;
        let units: Vec<u16> = b[at..at + len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        seen.push(
            String::from_utf16(&units)
                .unwrap()
                .trim_end_matches('\0')
                .to_string(),
        );
    }
    seen.retain(|n| !n.starts_with('.'));
    seen.sort();
    assert_eq!(seen, ["moved.bin", "old.txt"]);

    let f = r.open(1, "\\old.txt", DELETE, OPEN, 0).unwrap();
    assert_eq!(r.ask(|id| set(1, f, id, 13, &[1])).0, Status::OK);
    assert_eq!(r.ask(|id| close(1, f, id)).0, Status::OK);
    assert!(!dir.path().join("old.txt").exists());
}

/// Every message that would change something, against a folder without "Allow changes" and a writable one beside it as
/// the control.
#[test]
fn a_server_changes_nothing_in_a_read_only_folder() {
    if !myxterm_rdp_folders::SUPPORTED {
        return;
    }
    let dirs = [ordinary(), ordinary()];
    for d in &dirs {
        std::fs::write(d.path().join("a.txt"), b"keep").unwrap();
    }
    let mut r = Real::new(&[(dirs[0].path(), false), (dirs[1].path(), true)]);
    for (device, writable) in [(1, false), (2, true)] {
        let mut changes = 0;
        for (path, access, how, options) in [
            ("\\n.txt", WRITE, CREATE, 0),
            ("\\sub", READ, CREATE, FOLDER),
            // Overwrite, supersede, open or make.
            ("\\a.txt", WRITE, 5, 0),
            ("\\a.txt", WRITE, 0, 0),
            ("\\m.txt", READ, 3, 0),
            ("\\a.txt", WRITE, OPEN, 0),
            ("\\a.txt", DELETE, OPEN, 0x1000),
        ] {
            if let Ok(f) = r.open(device, path, access, how, options) {
                changes += 1;
                r.ask(|id| close(device, f, id));
            }
        }
        assert_eq!(changes, if writable { 7 } else { 0 }, "{device}");
    }
    let f = r.open(1, "\\a.txt", READ, OPEN, 0).unwrap();
    let name = utf16("\\b.txt");
    let rename = [&[1, 0][..], &(name.len() as u32).to_le_bytes(), &name].concat();
    for m in [
        write(1, f, 1, 0, b"XXXX"),
        set(1, f, 1, 20, &0u64.to_le_bytes()),
        set(1, f, 1, 19, &0u64.to_le_bytes()),
        set(1, f, 1, 10, &rename),
        set(1, f, 1, 13, &[1]),
        set(1, f, 1, 4, &[1; 36]),
    ] {
        let (st, _) = r.ask(|id| {
            let mut m = m.clone();
            m[12..16].copy_from_slice(&id.to_le_bytes());
            m
        });
        assert!(
            [Status::ACCESS_DENIED, Status::MEDIA_WRITE_PROTECTED].contains(&st),
            "{st:?}"
        );
    }
    r.ask(|id| close(1, f, id));
    assert_eq!(
        std::fs::read(dirs[0].path().join("a.txt")).unwrap(),
        b"keep"
    );
    assert_eq!(std::fs::read_dir(dirs[0].path()).unwrap().count(), 1);
}

#[test]
fn a_server_doesnt_leave_the_folder() {
    if !myxterm_rdp_folders::SUPPORTED {
        return;
    }
    let outer = ordinary();
    let inner = outer.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    std::fs::write(outer.path().join("secret.txt"), b"secret").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../secret.txt", inner.join("link.txt")).unwrap();
    let mut r = Real::new(&[(&inner, true)]);
    for p in [
        "\\..\\secret.txt",
        "\\x\\..\\..\\secret.txt",
        "..\\secret.txt",
        "\\../secret.txt",
        "\\link.txt",
        "\\\\host\\share\\secret.txt",
        "\\C:\\secret.txt",
    ] {
        for (access, how) in [(READ, OPEN), (WRITE, 3), (WRITE, 5)] {
            assert!(r.open(1, p, access, how, 0).is_err(), "{p}");
        }
    }
    assert_eq!(
        std::fs::read(outer.path().join("secret.txt")).unwrap(),
        b"secret"
    );
}
