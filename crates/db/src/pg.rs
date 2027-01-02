//! One connection to a PostgreSQL server that only reads.
//!
//! Every statement has a transaction of its own: `BEGIN … READ ONLY`, the limits with `SET LOCAL`, a query that asks the
//! server who and where it is, then the statement, then always `ROLLBACK`. So no setting stays, not even for others
//! behind a pooler, which gives one server connection to many clients. What outlives a `ROLLBACK` is dealt with by name:
//! advisory locks are given back in the same message, and `PREPARE` isn't sent ([`crate::first`]). The query comes first
//! for a second reason: after it the server refuses to make the transaction a writing one.

use crate::fail::{Fail, Method, ServerError};
use crate::first;
use crate::rows::{Column, Keep, Row, columns, values};
use crate::text::head;
use crate::tls::{Binding, Tls, binding, start};
use crate::wire::{Aside, Cut, Frame, Heard, Step, Stream, Wire};
use bytes::{Bytes, BytesMut};
use postgres_protocol::IsNull;
use postgres_protocol::authentication::sasl::{
    ChannelBinding, SCRAM_SHA_256, SCRAM_SHA_256_PLUS, ScramSha256,
};
use postgres_protocol::message::frontend;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Rows of one page.
    pub page: usize,
    /// Rows of one result, over all pages.
    pub rows: usize,
    pub cell: usize,
    /// Memory of a page; it ends early here.
    pub bytes: usize,
    pub statement: Duration,
    pub lock: Duration,
    /// How long a result is held open for its next page.
    pub hold: Duration,
}

/// Memory of a whole result.
pub const RESULT: usize = 64 * 1024 * 1024;

impl Limits {
    pub fn new(prod: bool) -> Limits {
        Limits {
            page: 1000,
            rows: 100_000,
            cell: 64 * 1024,
            bytes: 16 * 1024 * 1024,
            statement: Duration::from_secs(30),
            lock: Duration::from_secs(5),
            hold: Duration::from_secs(if prod { 30 } else { 60 }),
        }
    }
}

/// How the server knew who it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignIn {
    /// The server asked for nothing: it proved nothing, either.
    NotAsked,
    /// Both sides proved that they know the password.
    Proven,
    /// And over this very TLS connection.
    Bound,
}

/// What the server says about itself.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    /// The number that a server gets when it is made. Not every account may read it.
    pub system: Option<String>,
    pub user: String,
    /// The account of the sign-in; `user` differs after `SET ROLE` by the account's settings.
    pub login: String,
    pub database: String,
    pub address: Option<String>,
    pub port: Option<String>,
    pub started: String,
    /// A copy that only follows another server.
    pub replica: bool,
}

impl Identity {
    /// Whether it is the same server, database and account as before. Whether it is a copy may change.
    fn goes_on(&self, now: &Identity) -> bool {
        let of = |i: &Identity| Identity {
            system: None,
            replica: false,
            ..i.clone()
        };
        of(self) == of(now)
    }
}

#[derive(Clone)]
pub struct Notice {
    pub severity: String,
    pub message: String,
}

/// Why a result ends where it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// All rows are here; the server's word for it (`SELECT 5`).
    All(String),
    /// There may be more, and the result is still open on the server.
    More,
    /// The limit of rows or of memory; nothing is open any more.
    Limit,
}

pub struct Page {
    /// `None` for a statement without a result.
    pub columns: Option<Vec<Column>>,
    pub rows: Vec<Row>,
    pub end: End,
    pub notices: Vec<Notice>,
    /// Notices that weren't kept.
    pub more_notices: u32,
    /// The statement changed how values are written: dates and numbers may look different from here on.
    pub other_format: bool,
    /// The server changed between main server and copy since the sign-in.
    pub replica: bool,
}

/// Enough to ask the server to stop the running statement.
#[derive(Clone)]
pub struct CancelKey(Bytes);

struct Open {
    columns: usize,
    rows: usize,
    bytes: usize,
}

pub struct Client {
    wire: Wire,
    /// The server's word about the transaction: `I`, `T` or `E`.
    txn: u8,
    /// Our transaction runs: only our own `ROLLBACK` may end it.
    begun: bool,
    dead: bool,
    aside: Aside,
    notices: Vec<Notice>,
    more_notices: u32,
    /// Whether a change of the settings is somebody else's than ours.
    watch: bool,
    other_format: bool,
    open: Option<Open>,
    major: u32,
    pub version: String,
    pub sign_in: SignIn,
    /// The certificate of the server, if there is TLS.
    pub certificate: Option<Vec<u8>>,
    pub cancel: Option<CancelKey>,
    pub identity: Identity,
    /// Why this account can do more than read, whatever the transaction says. Empty for an ordinary one.
    pub powers: Vec<String>,
}

const PORTAL: &str = "myxterm";
const END: &str = "ROLLBACK; SELECT pg_catalog.pg_advisory_unlock_all()";
const NOTICES: usize = 100;
const TOLD: usize = 2 * 1024;

/// The settings that values depend on, and what they must begin with.
const FORMAT: [(&str, &str, &str); 5] = [
    ("client_encoding", "UTF8", "UTF8"),
    ("DateStyle", "ISO", "ISO"),
    ("IntervalStyle", "postgres", "postgres"),
    ("extra_float_digits", "3", "3"),
    ("bytea_output", "hex", "hex"),
];

/// Roles whose members reach files, programs or other people's sessions, and the administrators of the large clouds.
const POWERS: &str = "'pg_execute_server_program', 'pg_write_server_files', 'pg_read_server_files', \
     'pg_signal_backend', 'pg_maintain', 'rds_superuser', 'cloudsqlsuperuser', 'alloydbsuperuser', 'azure_pg_admin'";

pub struct Login<'a> {
    pub user: &'a str,
    pub database: &'a str,
    pub password: Option<&'a Zeroizing<String>>,
}

impl Client {
    /// Signs in. The password leaves this computer only as a SCRAM proof.
    pub async fn connect(
        stream: Box<dyn Stream>,
        tls: Option<&Tls>,
        login: &Login<'_>,
        limits: &Limits,
    ) -> Result<Client, Fail> {
        let (stream, certificate) = match tls {
            Some(t) => {
                let (s, c) = start(stream, t).await?;
                (s, Some(c))
            }
            None => (stream, None),
        };
        let bind_to = certificate.as_deref().map_or(Binding::NoTls, binding);
        let mut c = Client {
            wire: Wire::new(stream),
            txn: b'I',
            begun: false,
            dead: false,
            aside: Aside::default(),
            notices: Vec::new(),
            more_notices: 0,
            watch: false,
            other_format: false,
            open: None,
            major: 0,
            version: String::new(),
            sign_in: SignIn::NotAsked,
            certificate,
            cancel: None,
            identity: Identity {
                system: None,
                user: String::new(),
                login: String::new(),
                database: String::new(),
                address: None,
                port: None,
                started: String::new(),
                replica: false,
            },
            powers: Vec::new(),
        };
        let mut b = BytesMut::new();
        let who = [
            ("user", login.user),
            ("database", login.database),
            ("client_encoding", "UTF8"),
            ("application_name", "MyXterm"),
        ];
        frontend::startup_message(who, &mut b).map_err(|_| Fail::Protocol("a NUL in a name"))?;
        c.wire.send(&b).await?;
        c.sign_in = c.authenticate(login, bind_to).await?;
        c.settle().await?;
        if c.major < 10 {
            return Err(Fail::TooOld(c.major));
        }
        c.identity = c.begin(limits, false).await?;
        c.rollback().await?;
        c.look_at_account(limits).await?;
        Ok(c)
    }

    async fn authenticate(&mut self, login: &Login<'_>, bind_to: Binding) -> Result<SignIn, Fail> {
        let (code, mut rest) = self.asked().await?;
        match code {
            0 => return Ok(SignIn::NotAsked),
            10 => {}
            3 => return Err(Fail::Method(Method::Clear)),
            5 => return Err(Fail::Method(Method::Md5)),
            n => return Err(Fail::Method(Method::Other(n))),
        }
        let (mut plain, mut plus) = (false, false);
        while rest.0.first().is_some_and(|b| *b != 0) {
            let m = rest.cstr()?;
            plain |= m == SCRAM_SHA_256;
            plus |= m == SCRAM_SHA_256_PLUS;
        }
        let (name, how, sign_in) = match (plus, plain, bind_to) {
            // The server believes in TLS that isn't here.
            (true, _, Binding::NoTls) => return Err(Fail::Between),
            (true, _, Binding::Point(p)) => (
                SCRAM_SHA_256_PLUS,
                ChannelBinding::tls_server_end_point(p),
                SignIn::Bound,
            ),
            // "I could have": if somebody took the offer away, the server sees it here and refuses.
            (false, true, Binding::Point(_)) => {
                (SCRAM_SHA_256, ChannelBinding::unrequested(), SignIn::Proven)
            }
            (_, true, _) => (SCRAM_SHA_256, ChannelBinding::unsupported(), SignIn::Proven),
            _ => return Err(Fail::Method(Method::Other(10))),
        };
        let password = login.password.ok_or(Fail::PasswordWanted)?;
        let mut scram = ScramSha256::new(password.as_bytes(), how);
        let bad = |_| Fail::Protocol("the sign-in");
        let mut b = BytesMut::new();
        frontend::sasl_initial_response(name, scram.message(), &mut b).map_err(bad)?;
        self.wire.send(&b).await?;
        let (11, more) = self.asked().await? else {
            return Err(Fail::Protocol("the sign-in"));
        };
        scram.update(&more.0).map_err(bad)?;
        b.clear();
        frontend::sasl_response(scram.message(), &mut b).map_err(bad)?;
        self.wire.send(&b).await?;
        let (12, last) = self.asked().await? else {
            return Err(Fail::NotProven);
        };
        // Nothing more is sent before the server has shown that it knows the password, too.
        scram.finish(&last.0).map_err(|_| Fail::NotProven)?;
        match self.asked().await? {
            (0, _) => Ok(sign_in),
            _ => Err(Fail::Protocol("the sign-in")),
        }
    }

    async fn asked(&mut self) -> Result<(i32, Cut), Fail> {
        let f = self.wire.frame(Step::SignIn).await?;
        if f.tag == b'E' {
            return Err(Fail::Server(Box::new(server_error(f.body)?)));
        }
        let mut c = Cut(f.body);
        Ok((c.i32()?, c))
    }

    async fn settle(&mut self) -> Result<(), Fail> {
        loop {
            let f = self.next(Step::Settling).await?;
            match f.tag {
                b'K' if f.body.len() >= 8 => self.cancel = Some(CancelKey(f.body)),
                b'E' => return Err(Fail::Server(Box::new(server_error(f.body)?))),
                b'Z' => return self.ready(&f),
                _ => return Err(Fail::Protocol("the start")),
            }
        }
    }

    fn ready(&mut self, f: &Frame) -> Result<(), Fail> {
        match f.body.first() {
            Some(t @ (b'I' | b'T' | b'E')) => {
                self.txn = *t;
                Ok(())
            }
            _ => Err(Fail::Protocol("the state of the transaction")),
        }
    }

    /// The next message that is an answer; the others are looked at here.
    async fn next(&mut self, step: Step) -> Result<Frame, Fail> {
        loop {
            let f = self.wire.frame(step).await?;
            match f.tag {
                b'N' => {
                    self.aside.add(&f)?;
                    if self.notices.len() < NOTICES {
                        let e = server_error(f.body)?;
                        self.notices.push(Notice {
                            severity: e.severity,
                            message: head(&e.message, TOLD).to_string(),
                        });
                    } else {
                        self.more_notices += 1;
                    }
                }
                b'S' => {
                    self.aside.add(&f)?;
                    let mut c = Cut(f.body);
                    let (name, value) = (c.cstr()?, c.cstr()?);
                    c.end()?;
                    self.setting(&name, &String::from_utf8_lossy(&value));
                }
                b'A' => self.aside.add(&f)?,
                _ => return Ok(f),
            }
        }
    }

    fn setting(&mut self, name: &[u8], value: &str) {
        if name == b"server_version" {
            self.version = head(value, 200).to_string();
            let major: String = value.chars().take_while(char::is_ascii_digit).collect();
            self.major = major.parse().unwrap_or(0);
        }
        let other =
            (FORMAT.iter()).any(|(n, _, want)| n.as_bytes() == name && !value.starts_with(want));
        self.other_format |= self.watch && other;
    }

    /// Our own statements, whose text holds nothing from outside. Gives the only row, if there is one.
    async fn simple(&mut self, sql: &str) -> Result<Option<Vec<Option<Bytes>>>, Fail> {
        let mut b = BytesMut::new();
        frontend::query(sql, &mut b).map_err(|_| Fail::Protocol("a NUL"))?;
        self.wire.send(&b).await?;
        let (mut row, mut width, mut error) = (None, 0, None);
        loop {
            let f = self.next(Step::Simple).await?;
            match f.tag {
                b'T' => width = columns(f)?.len(),
                b'D' if row.is_none() => row = Some(values(f, width)?),
                b'C' | b'I' => {}
                b'E' if error.is_none() => {
                    let e = server_error(f.body)?;
                    if e.is_fatal() {
                        return Err(Fail::Server(Box::new(e)));
                    }
                    error = Some(e);
                }
                b'Z' => {
                    self.ready(&f)?;
                    return match error {
                        Some(e) => Err(Fail::Server(Box::new(e))),
                        None => Ok(row),
                    };
                }
                _ => return Err(Fail::Protocol("an answer too many")),
            }
        }
    }

    /// Begins a transaction that only reads, with its limits, and asks who answers. `ours`: for our own questions names
    /// are looked for in the server's catalogue only, so nobody's function of the same name is run.
    async fn begin(&mut self, limits: &Limits, ours: bool) -> Result<Identity, Fail> {
        self.watch = false;
        self.other_format = false;
        self.aside = Aside::default();
        self.notices.clear();
        self.more_notices = 0;
        let ms = |d: Duration| d.as_millis().clamp(1, i32::MAX as u128);
        // The server's clock runs a little longer than ours, which closes in the proper way.
        let hold = limits.hold + Duration::from_secs(5);
        let mut sql = format!(
            "BEGIN TRANSACTION READ ONLY; SET LOCAL statement_timeout = {}; SET LOCAL lock_timeout = {}; \
             SET LOCAL idle_in_transaction_session_timeout = {}; ",
            ms(limits.statement),
            ms(limits.lock),
            ms(hold),
        );
        if self.major >= 17 {
            // The first page, the time it is held, and a last page.
            let all = limits.statement * 2 + hold + Duration::from_secs(5);
            sql.push_str(&format!("SET LOCAL transaction_timeout = {}; ", ms(all)));
        }
        for (name, value, _) in FORMAT {
            sql.push_str(&format!("SET LOCAL {name} = '{value}'; "));
        }
        if ours {
            sql.push_str("SET LOCAL search_path = pg_catalog, pg_temp; ");
        }
        sql.push_str("SELECT ");
        for name in ["transaction_read_only", "statement_timeout"] {
            sql.push_str(&format!("pg_catalog.current_setting('{name}'), "));
        }
        for (name, _, _) in FORMAT {
            sql.push_str(&format!("pg_catalog.current_setting('{name}'), "));
        }
        sql.push_str(
            "current_user, session_user, pg_catalog.current_database(), \
             pg_catalog.host(pg_catalog.inet_server_addr()), pg_catalog.inet_server_port(), \
             pg_catalog.pg_postmaster_start_time(), pg_catalog.pg_is_in_recovery()",
        );
        let row = self.simple(&sql).await?.unwrap_or_default();
        let mut row = row.into_iter();
        let mut take = || {
            let v = row.next().ok_or(Fail::Protocol("a short answer"))?;
            Ok::<_, Fail>(v.map(|b| head(&String::from_utf8_lossy(&b), 1024).to_string()))
        };
        if take()?.as_deref() != Some("on") {
            return Err(Fail::NotReadOnly);
        }
        if matches!(take()?.as_deref(), None | Some("0")) {
            return Err(Fail::Protocol("no limit of time"));
        }
        for (_, _, want) in FORMAT {
            if !take()?.is_some_and(|v| v.starts_with(want)) {
                return Err(Fail::Protocol("the format of values"));
            }
        }
        let mut word = || Ok::<_, Fail>(take()?.unwrap_or_default());
        let (user, login, database) = (word()?, word()?, word()?);
        let some = |s: String| (!s.is_empty()).then_some(s);
        let now = Identity {
            system: None,
            user,
            login,
            database,
            address: some(word()?),
            port: some(word()?),
            started: word()?,
            replica: word()? == "t",
        };
        if self.txn != b'T' {
            return Err(Fail::NotReadOnly);
        }
        self.begun = true;
        self.watch = true;
        Ok(now)
    }

    /// Ends the transaction; whatever was set in it is gone, and so are the advisory locks, which would outlive it. In one
    /// message, so that a pooler lends the server connection to nobody in between.
    async fn rollback(&mut self) -> Result<(), Fail> {
        self.watch = false;
        self.open = None;
        self.begun = false;
        // A wish to stop that comes late can meet this instead of the statement. It never comes three times.
        for _ in 0..3 {
            match self.simple(END).await {
                Ok(_) if self.txn == b'I' => return Ok(()),
                Ok(_) => break,
                Err(e) if e.is_harmless() => {}
                Err(e) => return Err(e),
            }
        }
        Err(Fail::Protocol("a transaction that doesn't end"))
    }

    /// Reads what this account may do beyond reading, and the server's own number where it may be read.
    async fn look_at_account(&mut self, limits: &Limits) -> Result<(), Fail> {
        let sql = format!(
            "SELECT CASE WHEN r.rolsuper THEN 'superuser' END FROM pg_roles r WHERE r.rolname = current_user \
             UNION ALL SELECT g.rolname::text FROM pg_roles g WHERE g.rolname IN ({POWERS}) \
             AND pg_has_role(current_user, g.oid, 'MEMBER') ORDER BY 1 LIMIT 20"
        );
        // An error here must not look like an ordinary account.
        self.powers = (self.ask(&sql, &[], limits, 20).await?.into_iter())
            .filter_map(|r| r.into_vec().into_iter().next().flatten())
            .map(|c| c.text.into_string())
            .collect();
        // A superuser is a member of every role: that one word says it all.
        if self.powers.iter().any(|p| p == "superuser") {
            self.powers = vec!["superuser".into()];
        }
        let number = "SELECT system_identifier::text FROM pg_control_system()";
        self.identity.system = match self.ask(number, &[], limits, 1).await {
            Ok(r) => (r.into_iter().next())
                .and_then(|r| r.into_vec().into_iter().next().flatten())
                .map(|c| c.text.into_string()),
            Err(e) if e.is_harmless() => None,
            Err(e) => return Err(e),
        };
        Ok(())
    }

    /// Whatever fails so that the next message can't be understood ends this connection.
    fn note<T>(&mut self, r: Result<T, Fail>) -> Result<T, Fail> {
        if let Err(e) = &r
            && !e.is_harmless()
        {
            self.dead = true;
        }
        r
    }

    pub fn heard(&self) -> Heard {
        self.wire.heard.clone()
    }

    pub fn is_dead(&self) -> bool {
        self.dead
    }

    /// A result is open on the server, waiting for [`Client::more`].
    pub fn is_held(&self) -> bool {
        self.open.is_some()
    }

    /// Runs one statement and gives its first page.
    pub async fn run(&mut self, sql: &str, limits: &Limits) -> Result<Page, Fail> {
        if self.dead {
            return Err(Fail::NotNow);
        }
        first::check(sql).map_err(Fail::Refused)?;
        let r = self.run_in(sql, &[], limits, false).await;
        let r = self.after(r).await;
        self.note(r)
    }

    /// Asks the catalogue; `sql` is ours, what comes from outside goes in as a value.
    pub async fn ask(
        &mut self,
        sql: &str,
        with: &[&str],
        limits: &Limits,
        most: usize,
    ) -> Result<Vec<Row>, Fail> {
        if self.dead {
            return Err(Fail::NotNow);
        }
        let limits = Limits {
            page: most,
            rows: most,
            cell: 4096,
            ..*limits
        };
        let r = self.run_in(sql, with, &limits, true).await;
        let r = match self.after(r).await {
            Ok(p) => {
                // More than was wanted isn't read.
                let r = match self.open.is_some() {
                    true => self.rollback().await,
                    false => Ok(()),
                };
                r.map(|()| p.rows)
            }
            Err(e) => Err(e),
        };
        self.note(r)
    }

    /// The next page of the open result.
    pub async fn more(&mut self, limits: &Limits) -> Result<Page, Fail> {
        if self.dead || self.open.is_none() {
            return Err(Fail::NotNow);
        }
        self.notices.clear();
        self.more_notices = 0;
        self.aside = Aside::default();
        let r = self
            .fetch(limits)
            .await
            .map(|(rows, end)| self.page(None, rows, end));
        let r = self.after(r).await;
        self.note(r)
    }

    /// Closes the open result.
    pub async fn release(&mut self) -> Result<(), Fail> {
        if self.dead || self.open.is_none() {
            return Ok(());
        }
        let r = self.rollback().await;
        self.note(r)
    }

    /// Ends the transaction unless the result stays open.
    async fn after(&mut self, r: Result<Page, Fail>) -> Result<Page, Fail> {
        let good = r.as_ref().map_or_else(Fail::is_harmless, |_| true);
        if good && self.begun && self.txn == b'I' {
            return Err(Fail::Escaped);
        }
        match r {
            Ok(p) if p.end == End::More => Ok(p),
            Err(e) if !e.is_harmless() => Err(e),
            r => {
                if self.txn != b'I' {
                    self.rollback().await?;
                }
                self.open = None;
                r
            }
        }
    }

    async fn run_in(
        &mut self,
        sql: &str,
        with: &[&str],
        limits: &Limits,
        ours: bool,
    ) -> Result<Page, Fail> {
        if self.open.is_some() {
            self.rollback().await?;
        }
        let now = self.begin(limits, ours).await?;
        if !self.identity.login.is_empty() && !self.identity.goes_on(&now) {
            return Err(Fail::Changed);
        }
        self.identity.replica = now.replica;
        let mut b = BytesMut::new();
        let bad = |_| Fail::Protocol("a NUL");
        let text = 25u32;
        frontend::parse("", sql, with.iter().map(|_| text), &mut b).map_err(bad)?;
        frontend::bind(
            PORTAL,
            "",
            [0i16],
            with,
            |v, b| {
                b.extend_from_slice(v.as_bytes());
                Ok(IsNull::No)
            },
            [0i16],
            &mut b,
        )
        .map_err(|_| Fail::Protocol("a value"))?;
        frontend::describe(b'P', PORTAL, &mut b).map_err(bad)?;
        frontend::flush(&mut b);
        self.wire.send(&b).await?;
        self.step(Step::Parsed).await?;
        self.step(Step::Bound).await?;
        let f = self.step(Step::Described).await?;
        let cols = (f.tag == b'T').then(|| columns(f)).transpose()?;
        self.open = Some(Open {
            columns: cols.as_ref().map_or(0, Vec::len),
            rows: 0,
            bytes: 0,
        });
        let (rows, end) = self.fetch(limits).await?;
        Ok(self.page(cols, rows, end))
    }

    fn page(&mut self, columns: Option<Vec<Column>>, rows: Vec<Row>, end: End) -> Page {
        Page {
            columns,
            rows,
            end,
            notices: std::mem::take(&mut self.notices),
            more_notices: self.more_notices,
            other_format: self.other_format,
            replica: self.identity.replica,
        }
    }

    /// One answer; an error of the statement leaves the connection ready for the next.
    async fn step(&mut self, step: Step) -> Result<Frame, Fail> {
        let f = self.next(step).await?;
        if f.tag != b'E' {
            return Ok(f);
        }
        let e = server_error(f.body)?;
        if !e.is_fatal() {
            self.sync().await?;
        }
        Err(Fail::Server(Box::new(e)))
    }

    async fn sync(&mut self) -> Result<(), Fail> {
        let mut b = BytesMut::new();
        frontend::sync(&mut b);
        self.wire.send(&b).await?;
        let f = self.next(Step::Ready).await?;
        match f.tag {
            b'Z' => self.ready(&f),
            _ => Err(Fail::Server(Box::new(server_error(f.body)?))),
        }
    }

    async fn fetch(&mut self, limits: &Limits) -> Result<(Vec<Row>, End), Fail> {
        let Some(open) = &self.open else {
            return Err(Fail::NotNow);
        };
        let (width, had, held) = (open.columns, open.rows, open.bytes);
        let mut keep = Keep::new(limits.cell, limits.bytes, RESULT.saturating_sub(held));
        let page = limits.page.min(limits.rows.saturating_sub(had)).max(1);
        let end = loop {
            // Few rows first: how long they are isn't known yet.
            let n = match keep.rows.len() {
                0 => page.min(100),
                n => {
                    let each = (keep.bytes / n).max(1);
                    let room = limits.bytes.saturating_sub(keep.bytes) / each;
                    room.clamp(1, page - n)
                }
            };
            let mut b = BytesMut::new();
            frontend::execute(PORTAL, n as i32, &mut b).map_err(|_| Fail::Protocol("a NUL"))?;
            frontend::flush(&mut b);
            self.wire.send(&b).await?;
            let mut came = 0;
            let tag = loop {
                let f = self.step(Step::Rows).await?;
                match f.tag {
                    b'D' => {
                        came += 1;
                        if came > n {
                            return Err(Fail::Protocol("more rows than asked for"));
                        }
                        keep.add(f, width)?;
                    }
                    b's' => break None,
                    b'C' => {
                        let tag = Cut(f.body).cstr()?;
                        break Some(head(&String::from_utf8_lossy(&tag), 100).to_string());
                    }
                    _ => break Some(String::new()),
                }
            };
            if let Some(tag) = tag {
                self.sync().await?;
                break End::All(tag);
            }
            if came < n {
                return Err(Fail::Protocol("a pause too early"));
            }
            if keep.rows.len() >= page || keep.is_full() {
                self.sync().await?;
                let rows = had + keep.rows.len();
                break match rows >= limits.rows || held + keep.bytes >= RESULT - limits.bytes {
                    true => End::Limit,
                    false => End::More,
                };
            }
        };
        if let Some(open) = &mut self.open {
            open.rows += keep.rows.len();
            open.bytes += keep.bytes;
        }
        Ok((keep.rows, end))
    }

    /// Waits while nothing runs, and ends only when the connection does. May be dropped at any time.
    pub async fn idle(&mut self) -> Fail {
        let e = match self.next(Step::Idle).await {
            Ok(f) => match server_error(f.body) {
                Ok(e) => Fail::Server(Box::new(e)),
                Err(e) => e,
            },
            Err(e) => e,
        };
        self.dead = true;
        e
    }

    pub async fn close(&mut self) {
        self.dead = true;
        self.wire.close().await;
    }
}

/// Asks the server to stop what runs on the connection of `key`: over a stream of its own, with TLS if that connection has
/// it. That it was sent doesn't mean that it stopped.
pub async fn cancel(
    stream: Box<dyn Stream>,
    tls: Option<&Tls>,
    key: &CancelKey,
) -> Result<(), Fail> {
    let mut s = match tls {
        Some(t) => start(stream, t).await?.0,
        None => stream,
    };
    let mut b = (key.0.len() as u32 + 8).to_be_bytes().to_vec();
    b.extend(80_877_102u32.to_be_bytes());
    b.extend_from_slice(&key.0);
    s.write_all(&b).await?;
    s.flush().await?;
    // The server closes when it has passed the wish on.
    let _ = s.read(&mut [0u8; 1]).await;
    Ok(())
}

fn server_error(body: Bytes) -> Result<ServerError, Fail> {
    let (mut c, mut e) = (Cut(body), ServerError::default());
    loop {
        let kind = c.u8()?;
        if kind == 0 {
            c.end()?;
            return Ok(e);
        }
        let v = c.cstr()?;
        let text = || head(&String::from_utf8_lossy(&v), crate::text::LINE).to_string();
        match kind {
            // `V` is never translated; `S` is, and comes first.
            b'V' => e.severity = text(),
            b'S' if e.severity.is_empty() => e.severity = text(),
            b'C' => e.code = text(),
            b'M' => e.message = text(),
            b'D' => e.detail = text(),
            b'H' => e.hint = text(),
            b'P' => e.position = text().parse().ok(),
            _ => {}
        }
    }
}
