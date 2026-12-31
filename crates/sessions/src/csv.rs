//! Sessions as a table: CSV import and export (SESS-007), for lists kept in a spreadsheet or written by a script.
//!
//! The first line names the columns, in any order and any case: `name`, `folder` (`DC-East/Firewalls`), `type` (ssh, mosh,
//! telnet, rdp, vnc; empty = ssh), `host`, `port`, `user`, `jump`, `key`, `environment`, `notes`. Only `host` is needed.
//! The separator (comma, semicolon or tab) is found in that line: Excel writes a semicolon in many countries.
//!
//! Security (REG-025, untrusted input): limits and checks as in [`crate::putty`]. A password column is counted and never
//! read into a session. An ID in the file is not used: permissions given to a session hang on its ID, so a file must not
//! choose one. Export writes no secrets, and a cell a spreadsheet would run as a formula gets a leading `'`, which the
//! import takes off again.

use crate::putty::{
    Builder, Found, MAX_FIELD_BYTES, MAX_FILE_BYTES, check_host, check_user, checked, decode_text,
};
pub use crate::putty::{Import, ImportError, Skipped};
use crate::{Entry, Kind, validate_folder_name};

/// The columns of an export, in order. Also a template: the header alone is a valid file.
pub const COLUMNS: [&str; 10] = [
    "name",
    "folder",
    "type",
    "host",
    "port",
    "user",
    "jump",
    "key",
    "environment",
    "notes",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Col {
    Name,
    Folder,
    Type,
    Host,
    Port,
    User,
    Jump,
    Key,
    Environment,
    Notes,
    Password,
    Unknown,
}

fn column(title: &str) -> Col {
    let t: String = title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    match t.as_str() {
        "name" | "label" | "title" | "alias" | "sessionname" => Col::Name,
        "folder" | "group" | "groups" | "path" => Col::Folder,
        "type" | "protocol" | "kind" => Col::Type,
        "host" | "hostname" | "address" | "ip" | "ipaddress" | "server" | "hostnameip" => Col::Host,
        "port" => Col::Port,
        "user" | "username" | "login" => Col::User,
        "jump" | "jumphost" | "proxyjump" | "gateway" | "bastion" => Col::Jump,
        "key" | "keyfile" | "identityfile" | "privatekey" | "sshkey" => Col::Key,
        "environment" | "env" => Col::Environment,
        "notes" | "note" | "description" | "comment" | "comments" => Col::Notes,
        "password" | "pass" | "passwd" | "secret" | "passphrase" => Col::Password,
        _ => Col::Unknown,
    }
}

/// Splits a table into rows of cells (RFC 4180: quotes, doubled quotes, line breaks inside quotes).
struct Rows<'a> {
    rest: &'a str,
    sep: char,
    line: usize,
}

impl Rows<'_> {
    /// The next row that isn't blank, with the number of the line it starts on. `Err` = a quote that never ends.
    fn next(&mut self) -> Option<Result<(usize, Vec<String>), usize>> {
        loop {
            if self.rest.is_empty() {
                return None;
            }
            let start = self.line;
            let mut cells = vec![String::new()];
            let mut quoted = false;
            let mut end = self.rest.len();
            let mut it = self.rest.char_indices().peekable();
            while let Some((i, c)) = it.next() {
                let cell = cells.last_mut()?;
                if quoted {
                    match c {
                        '"' if it.peek().is_some_and(|(_, n)| *n == '"') => {
                            cell.push('"');
                            it.next();
                        }
                        '"' => quoted = false,
                        _ => {
                            self.line += usize::from(c == '\n');
                            cell.push(c);
                        }
                    }
                } else if c == '"' && cell.trim().is_empty() {
                    cell.clear();
                    quoted = true;
                } else if c == self.sep {
                    cells.push(String::new());
                } else if c == '\n' {
                    self.line += 1;
                    end = i + 1;
                    break;
                } else {
                    cell.push(c);
                }
            }
            if quoted {
                self.rest = "";
                return Some(Err(start));
            }
            self.rest = &self.rest[end..];
            if cells.iter().any(|c| !c.trim().is_empty()) {
                return Some(Ok((start, cells)));
            }
        }
    }
}

/// Excel's own hint line, `sep=;`.
fn excel_separator(text: &str) -> Option<(char, &str)> {
    let (first, rest) = text.split_once('\n')?;
    let first = first.trim_end_matches('\r');
    let sep = first.get(..4).filter(|s| s.eq_ignore_ascii_case("sep="))?;
    let mut c = first[sep.len()..].chars();
    let sep = c.next()?;
    c.next().is_none().then_some((sep, rest))
}

fn separator(header: &str) -> char {
    [';', '\t', ',']
        .into_iter()
        .max_by_key(|s| header.matches(*s).count())
        .unwrap_or(',')
}

/// Parses a table of sessions. What can't be used is listed with its line number.
pub fn parse(bytes: &[u8]) -> Result<Import, ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let bad = |why: &str| ImportError::Malformed(why.to_string());
    let text = decode_text(bytes);
    if text.contains('\0') {
        return Err(bad("this is not a text file; save the table as CSV"));
    }
    let (sep, rest, line) = match excel_separator(&text) {
        Some((sep, rest)) => (sep, rest, 2),
        None => {
            let header = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            (separator(header), text.as_str(), 1)
        }
    };
    let mut rows = Rows { rest, sep, line };
    let quote = |n: usize| {
        ImportError::Malformed(format!(
            "line {n}: a quotation mark is opened and never closed"
        ))
    };
    let (_, header) = match rows.next() {
        None => return Err(bad("the file is empty")),
        Some(r) => r.map_err(quote)?,
    };
    let cols: Vec<Col> = header.iter().map(|h| column(h)).collect();
    if !cols.contains(&Col::Host) {
        return Err(bad(
            "the first line must name the columns, and one of them must be \"host\"",
        ));
    }
    if let Some((i, _)) = cols
        .iter()
        .enumerate()
        .find(|(i, c)| **c != Col::Unknown && cols[..*i].contains(c))
    {
        return Err(ImportError::Malformed(format!(
            "the column \"{}\" is there twice",
            crate::putty::display_name(&header[i])
        )));
    }
    let mut b = Builder::default();
    while let Some(row) = rows.next() {
        let (line, cells) = match row {
            Ok(r) => r,
            Err(n) => {
                b.skip(
                    &format!("line {n}"),
                    "malformed",
                    "a quotation mark is opened and never closed; the rest was not read".into(),
                );
                break;
            }
        };
        if !b.admit() {
            break;
        }
        session(&mut b, line, &cols, &cells);
    }
    Ok(b.finish())
}

fn session(b: &mut Builder, line: usize, cols: &[Col], cells: &[String]) {
    let get = |want: Col| -> &str {
        let cell = cols
            .iter()
            .position(|c| *c == want)
            .and_then(|i| cells.get(i))
            .map_or("", |c| c.trim());
        // The export's guard against formulas.
        match cell.strip_prefix('\'') {
            Some(r) if r.starts_with(FORMULA) => r,
            _ => cell,
        }
    };
    let host = get(Col::Host);
    let name = Some(get(Col::Name))
        .filter(|n| !n.is_empty())
        .unwrap_or(host);
    let shown = format!("line {line}: {name}");
    let mut no = |why: String| b.skip(&shown, "malformed", why);
    if cells.len() > cols.len() && cells[cols.len()..].iter().any(|c| !c.trim().is_empty()) {
        return no("it has more cells than the first line has columns".into());
    }
    if cells.iter().any(|c| c.len() > MAX_FIELD_BYTES) {
        return no("a value is longer than 4 KiB".into());
    }
    let kind = match get(Col::Type).to_ascii_lowercase().as_str() {
        "" | "ssh" | "ssh2" => Kind::Ssh,
        "mosh" => Kind::Mosh,
        "telnet" => Kind::Telnet,
        "rdp" => Kind::Rdp,
        "vnc" => Kind::Vnc,
        _ => return no("the type must be ssh, mosh, telnet, rdp or vnc".into()),
    };
    let mut folder = Vec::new();
    for part in get(Col::Folder).split('/').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        match validate_folder_name(part) {
            Ok(p) => folder.push(p),
            Err(why) => return no(why),
        }
    }
    let jump = get(Col::Jump);
    if let Err(why) = check_jump(jump) {
        return no(format!("jump host {why}"));
    }
    if !jump.is_empty() && !matches!(kind, Kind::Ssh) {
        // Connecting without it would take another way than the file says.
        return no("a jump host works with ssh sessions only".into());
    }
    let mut key = get(Col::Key);
    // Termius and others keep the key itself in this column: never taken, the session still is.
    let inline = key.contains("-----BEGIN");
    if inline {
        key = "";
    }
    if key.chars().any(char::is_control) {
        return no("the key path contains control characters".into());
    }
    let env = get(Col::Environment);
    if env.chars().count() > 5
        && !matches!(env.to_ascii_lowercase().as_str(), "staging" | "production")
    {
        return no("the environment must be prod, staging, lab or at most 5 characters".into());
    }
    let (user, port) = (get(Col::User), get(Col::Port));
    let found = Found {
        // The same line gives the same ID, so the same file twice adds nothing.
        id: format!(
            "csv:{}/{name}|{}|{user}@{host}:{port}",
            folder.join("/"),
            kind.name()
        ),
        folder: &folder,
        name,
        kind,
        host,
        user,
        port,
    };
    let before = b.skipped_len();
    let Some(mut e) = checked(b, found) else {
        // Its reason is in the list; say where the line is.
        b.name_last_skipped(before, &shown);
        return;
    };
    let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
    e.jump = some(jump);
    if matches!(kind, Kind::Ssh | Kind::Mosh) {
        e.identity_file = some(key);
    }
    e.environment = some(env);
    e.notes = some(get(Col::Notes));
    if !get(Col::Password).is_empty() {
        b.saved_password();
    }
    if inline {
        b.unsupported(
            "private keys kept inside the file were not imported (choose a key file in MyXterm)",
        );
    }
    b.push(e);
}

/// `user@host:port`, several separated by commas.
fn check_jump(jump: &str) -> Result<(), String> {
    if jump.is_empty() {
        return Ok(());
    }
    for hop in jump.split(',').map(str::trim) {
        let (user, rest) = hop.rsplit_once('@').unwrap_or(("", hop));
        if !user.is_empty() {
            check_user(user).map_err(|w| format!("user {w}"))?;
        }
        let host = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((h, _)) => h,
            None if rest.matches(':').count() == 1 => rest.split(':').next().unwrap_or(""),
            None => rest,
        };
        if host.is_empty() {
            return Err("is empty".into());
        }
        check_host(host).map_err(String::from)?;
    }
    Ok(())
}

fn same(a: &Entry, b: &Entry) -> bool {
    a.kind == b.kind
        && a.name == b.name
        && a.folder == b.folder
        && a.host == b.host
        && a.user == b.user
        && a.port == b.port
}

/// Leaves out sessions that are saved already under another ID (an exported list that comes back after a change).
/// Returns how many.
pub fn drop_known(entries: &mut Vec<Entry>, saved: &[Entry]) -> usize {
    let known: std::collections::HashMap<&str, Vec<&Entry>> =
        saved
            .iter()
            .fold(std::collections::HashMap::new(), |mut m, e| {
                m.entry(e.host.as_str()).or_default().push(e);
                m
            });
    let before = entries.len();
    entries.retain(|e| {
        !known
            .get(e.host.as_str())
            .is_some_and(|v| v.iter().any(|s| same(s, e)))
    });
    before - entries.len()
}

/// Characters that make a spreadsheet take a cell for a formula.
const FORMULA: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

/// One cell of a CSV file, quoted where needed; a text that a spreadsheet would run as a formula gets a `'` before it.
pub fn cell(out: &mut String, s: &str) {
    let guard = if s.starts_with(FORMULA) { "'" } else { "" };
    if s.contains(['"', ',', ';', '\n', '\r', '\t']) || s.trim() != s {
        out.push('"');
        out.push_str(guard);
        out.push_str(&s.replace('"', "\"\""));
        out.push('"');
    } else {
        out.push_str(guard);
        out.push_str(s);
    }
}

/// A table to fill in: the header and one example.
pub fn template() -> String {
    let example = Entry {
        folder: vec!["DC-East".into(), "Firewalls".into()],
        environment: Some("lab".into()),
        ..crate::entry("fw-01", "192.0.2.10", Some("admin"), Some(22))
    };
    export([&example]).0
}

/// The sessions as CSV (UTF-8 with a byte-order mark, which Excel needs for anything but English), and how many were
/// left out because a table can't hold them: local shells, serial ports, web pages, and FTP and S3, whose protection
/// would be lost.
pub fn export<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> (String, usize) {
    let mut out = String::from("\u{FEFF}");
    out.push_str(&COLUMNS.join(","));
    out.push_str("\r\n");
    let mut left_out = 0;
    for e in entries {
        let kind = match e.kind {
            Kind::Ssh => "ssh",
            Kind::Mosh => "mosh",
            Kind::Telnet => "telnet",
            Kind::Rdp => "rdp",
            Kind::Vnc => "vnc",
            Kind::Local | Kind::Serial | Kind::Web | Kind::Ftp | Kind::S3 | Kind::Rlogin => {
                left_out += 1;
                continue;
            }
        };
        let port = e.port.map(|p| p.to_string()).unwrap_or_default();
        let folder = e.folder.join("/");
        let text = |o: &'a Option<String>| o.as_deref().unwrap_or("");
        let cells = [
            e.name.as_str(),
            &folder,
            kind,
            &e.host,
            &port,
            text(&e.user),
            text(&e.jump),
            text(&e.identity_file),
            text(&e.environment),
            text(&e.notes),
        ];
        for (i, c) in cells.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            cell(&mut out, c);
        }
        out.push_str("\r\n");
    }
    (out, left_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Import {
        parse(text.as_bytes()).expect("parses")
    }

    /// The column names Termius's own import template is filled with (as scripts that write it give them; Termius
    /// publishes no list, so not verified against the program). A key kept inside the file is never taken.
    #[test]
    fn a_table_with_termius_columns() {
        let i = ok(
            "Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password,SSH_KEY\n\
            Lab/Core,sw1,a,192.0.2.60,SSH,22,ops,SECRET,\"-----BEGIN OPENSSH PRIVATE KEY-----\nSECRETKEY\n\"\n",
        );
        let e = &i.entries[0];
        assert_eq!(e.folder, ["Lab", "Core"]);
        assert_eq!((e.name.as_str(), e.user.as_deref()), ("sw1", Some("ops")));
        assert_eq!(e.identity_file, None);
        assert_eq!((i.saved_passwords, i.unsupported_fields.len()), (1, 2));
        assert!(!format!("{i:?}").contains("SECRET"), "{i:?}");
    }

    #[test]
    fn a_spreadsheet_list_comes_in() {
        let i = ok(
            "Name;Group;Protocol;IP Address;Port;Username;Password;Env;Comment;Rack\r\n\
             fw1;DC-East/Firewalls;SSH;192.0.2.1;2222;ops;hunter2;prod;\"line 1\nline 2\";R7\r\n\
             \r\n\
             pc;;rdp;192.0.2.2;;;;;;\r\n",
        );
        assert_eq!(
            (i.entries.len(), i.skipped.len(), i.saved_passwords),
            (2, 0, 1)
        );
        let e = &i.entries[0];
        assert_eq!(
            (e.name.as_str(), e.host.as_str(), e.port),
            ("fw1", "192.0.2.1", Some(2222))
        );
        assert_eq!(e.folder, ["DC-East", "Firewalls"]);
        assert_eq!(e.user.as_deref(), Some("ops"));
        assert_eq!(e.environment.as_deref(), Some("prod"));
        assert_eq!(e.notes.as_deref(), Some("line 1\nline 2"));
        assert!(
            !format!("{i:?}").contains("hunter2"),
            "the password is nowhere"
        );
        assert_eq!(i.entries[1].kind, Kind::Rdp);
    }

    #[test]
    fn host_alone_is_enough_and_each_separator_is_found() {
        for t in [
            "host\na.example\n",
            "host,user\na.example,\n",
            "host\tuser\na.example\t",
            "sep=|\nhost|user\na.example|",
        ] {
            let i = ok(t);
            assert_eq!(
                (i.entries.len(), i.entries[0].name.as_str()),
                (1, "a.example"),
                "{t:?}"
            );
        }
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(
                "host\tname\na.example\tСервер\n"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            )
            .collect();
        assert_eq!(parse(&utf16).unwrap().entries[0].name, "Сервер");
    }

    #[test]
    fn a_bad_line_is_named_and_the_rest_comes_in() {
        let i = ok("name,host,port,type,folder,jump,environment\n\
             a,192.0.2.1,,,,,\n\
             b,192.0.2.1,99999,,,,\n\
             c,-oProxyCommand=x,,,,,\n\
             d,192.0.2.1,,gopher,,,\n\
             e,192.0.2.1,,,..,,\n\
             f,192.0.2.1,,,,-oX@y,\n\
             g,192.0.2.1,,,,,,extra\n\
             h,192.0.2.1,,rdp,,bastion,\n\
             i,192.0.2.1,,,,,productionn\n\
             j,,,,,,\n\
             k,192.0.2.9,,,,ops@bastion:2222,\n");
        let names: Vec<_> = i.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a", "k"], "{:?}", i.skipped);
        assert_eq!(i.entries[1].jump.as_deref(), Some("ops@bastion:2222"));
        for (s, line) in i.skipped.iter().zip(3..) {
            assert!(s.name.starts_with(&format!("line {line}: ")), "{s:?}");
        }
        assert_eq!(i.skipped.len(), 9);
    }

    #[test]
    fn hostile_tables_are_refused() {
        let err = |t: &[u8]| matches!(parse(t), Err(ImportError::Malformed(_)));
        assert!(err(b""));
        assert!(err(b"a,b\n1,2\n"), "no host column");
        assert!(err(b"host,ip\n1,2\n"), "host twice");
        assert!(err(b"\"host\n1,2\n"));
        assert!(err(b"PK\x03\x04\0\0host\n"), "an xlsx file");
        assert!(matches!(
            parse(&vec![b'a'; MAX_FILE_BYTES + 1]),
            Err(ImportError::TooLarge(_))
        ));
        let i = ok("host\nok.example\n\"never closed\nx\ny\n");
        assert_eq!((i.entries.len(), i.skipped.len()), (1, 1));
        let long = format!(
            "host,notes\na.example,{}\n",
            "x".repeat(MAX_FIELD_BYTES + 1)
        );
        assert_eq!(ok(&long).skipped.len(), 1);
        let e = ok("host,id\na.example,00000000-0000-4000-8000-000000000000\n");
        assert!(
            e.entries[0].id.starts_with("csv:"),
            "an ID in the file is not used"
        );
    }

    #[test]
    fn an_export_comes_back_the_same_and_runs_nothing_in_a_spreadsheet() {
        let mut a = ok(
            "name,host,user,port,folder,type,jump,key,environment,notes\n\
             \"quote \"\" , ; x\",192.0.2.1,ops,22,A/B,ssh,j@h:22,~/.ssh/k,lab,\"two\nlines\"\n\
             vnc,192.0.2.2,,5901,,vnc,,,,\n",
        )
        .entries;
        a[1].name = "=cmd|'/c calc'!A1".into();
        a[1].notes = Some("-1+1".into());
        // The table has no column for a protection mode: FTPS must not come back as plain FTP.
        for kind in [Kind::Local, Kind::Ftp, Kind::S3] {
            a.push(Entry {
                kind,
                name: "sh".into(),
                ..Default::default()
            });
        }
        let (text, left_out) = export(&a);
        assert_eq!(left_out, 3);
        assert!(text.contains("'=cmd") && text.contains("'-1+1") && !text.contains("\n="));
        let mut back = ok(&text);
        assert_eq!(back.entries.len(), 2, "{:?}", back.skipped);
        for (x, y) in back.entries.iter().zip(&a) {
            assert!(same(x, y), "{x:?} {y:?}");
            assert_eq!(
                (&x.jump, &x.identity_file, &x.environment, &x.notes),
                (&y.jump, &y.identity_file, &y.environment, &y.notes)
            );
        }
        // Saved under other IDs: known all the same.
        a[0].id = "x".into();
        assert_eq!(drop_known(&mut back.entries, &a), 2);
    }
}
