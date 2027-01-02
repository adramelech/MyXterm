//! Against real servers, prepared with setup.sql: `MYX_DB_REAL="10=127.0.0.1:5410 18=127.0.0.1:5418"`, their certificate
//! (all the same) in `MYX_DB_CERT` (DER), and a PgBouncer that lends by the transaction in `MYX_DB_POOL`.
//! In CI: .github/workflows/database.yml.

use myxterm_db::fail::Fail;
use myxterm_db::first::explain;
use myxterm_db::pg::{Client, End, Limits, Login, Page, SignIn, cancel};
use myxterm_db::tls::Tls;
use myxterm_db::tree::{Branch, Leaf, Relation, look, read};
use myxterm_tlstrust::{CertPin, Trust, sha256_fingerprint};
use std::time::Duration;
use tokio::net::TcpStream;
use zeroize::Zeroizing;

const PASSWORD: &str = "app-password";

fn servers() -> Vec<(u32, String)> {
    let all = std::env::var("MYX_DB_REAL").expect("MYX_DB_REAL");
    (all.split_whitespace())
        .map(|s| s.split_once('=').expect("version=address"))
        .map(|(v, a)| (v.parse().expect("a version"), a.to_string()))
        .collect()
}

fn tls() -> Option<Tls> {
    let file = std::env::var("MYX_DB_CERT").expect("MYX_DB_CERT");
    let cert = std::fs::read(file).expect("the certificate");
    Some(Tls {
        host: "db.example".into(),
        trust: Trust::Platform,
        pin: Some(CertPin(sha256_fingerprint(&cert))),
    })
}

fn limits() -> Limits {
    Limits::new(false)
}

async fn as_user(at: &str, tls: Option<&Tls>, user: &str) -> Result<Client, Fail> {
    let s = TcpStream::connect(at).await.expect("a server");
    let password = Zeroizing::new(PASSWORD.to_string());
    let login = Login {
        user,
        database: "postgres",
        password: Some(&password),
    };
    Client::connect(Box::new(s), tls, &login, &limits()).await
}

async fn open(at: &str, user: &str) -> Client {
    match as_user(at, tls().as_ref(), user).await {
        Ok(c) => c,
        Err(e) => panic!("{user}: {}", why(&e)),
    }
}

fn why(e: &Fail) -> String {
    match e {
        Fail::Server(e) => format!("{} {}", e.code, e.message),
        e => format!("{e:?}"),
    }
}

/// The error's code, or "ok".
async fn code(c: &mut Client, sql: &str) -> String {
    match c.run(sql, &limits()).await {
        Ok(_) => {
            c.release().await.expect("released");
            "ok".into()
        }
        Err(Fail::Server(e)) => e.code.clone(),
        Err(e) => format!("{e:?}"),
    }
}

async fn page(c: &mut Client, sql: &str) -> Page {
    c.run(sql, &limits())
        .await
        .unwrap_or_else(|e| panic!("{sql}: {}", why(&e)))
}

async fn one(c: &mut Client, sql: &str) -> String {
    let p = page(c, sql).await;
    p.rows[0][0]
        .as_ref()
        .map_or("NULL".into(), |c| c.text.to_string())
}

fn each<F: AsyncFn(u32, &str)>(f: F) {
    let rt = (tokio::runtime::Builder::new_current_thread())
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        for (version, at) in servers() {
            println!("=== PostgreSQL {version}");
            f(version, &at).await;
        }
    });
}

#[test]
#[ignore = "needs real servers"]
fn who_and_where() {
    each(async |version, at| {
        let c = open(at, "app").await;
        // Channel binding came with version 11.
        assert_eq!(
            c.sign_in,
            if version == 10 {
                SignIn::Proven
            } else {
                SignIn::Bound
            }
        );
        assert!(c.version.starts_with(&version.to_string()), "{}", c.version);
        println!(
            "{} powers {:?} number {:?}",
            c.version, c.powers, c.identity.system
        );
        assert!(c.powers.is_empty());
        assert_eq!(
            (c.identity.user.as_str(), c.identity.database.as_str()),
            ("app", "postgres")
        );
        assert!(!c.identity.replica && c.identity.address.is_some());
        let admin = open(at, "postgres").await;
        assert_eq!(admin.powers, ["superuser"]);
        assert!(admin.identity.system.is_some());
        let reader = open(at, "reader").await;
        assert_eq!(
            reader.powers,
            if version == 10 {
                vec![]
            } else {
                vec!["pg_read_server_files"]
            }
        );
        // Without TLS.
        let plain = as_user(at, None, "app").await;
        assert_eq!(plain.ok().map(|c| c.sign_in), Some(SignIn::Proven));
        match as_user(at, tls().as_ref(), "nobody").await {
            Err(Fail::Server(e)) => assert!(e.is_refused_login(), "{}", e.code),
            _ => panic!("let in"),
        }
    });
}

#[test]
#[ignore = "needs real servers"]
fn read_only_holds() {
    each(async |version, at| {
        for user in ["app", "postgres"] {
            let mut c = open(at, user).await;
            // After a query nobody makes the transaction a writing one.
            for (sql, want) in [
                ("SET transaction_read_only = off", "25001"),
                ("SET TRANSACTION READ WRITE", "25001"),
                (
                    "SELECT set_config('transaction_read_only', 'off', true)",
                    "25001",
                ),
                ("CREATE TABLE new (i int)", "25006"),
                ("INSERT INTO own VALUES (1)", "25006"),
                ("SELECT nextval('seq')", "25006"),
                (
                    "WITH x AS (INSERT INTO own VALUES (1) RETURNING i) SELECT * FROM x",
                    "25006",
                ),
                ("DO $$ BEGIN INSERT INTO own VALUES (1); END $$", "25006"),
                (
                    "DO $$ BEGIN COMMIT; END $$",
                    if version == 10 { "0A000" } else { "2D000" },
                ),
                ("SELECT 1; SELECT 2", "42601"),
                ("SELECT $1::int", "08P01"),
                ("VACUUM", "25001"),
            ] {
                assert_eq!(code(&mut c, sql).await, want, "{user}: {sql}");
            }
            // What a statement sets is gone with it.
            for sql in [
                "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
                "SET default_transaction_read_only = off",
                "SET search_path = trap",
                "SET statement_timeout = 0",
                "SELECT set_config('statement_timeout', '0', false)",
            ] {
                assert_eq!(code(&mut c, sql).await, "ok", "{sql}");
            }
            // What outlives a transaction: a prepared one isn't sent, locks are given back. Every account may do both.
            assert_eq!(one(&mut c, "SHOW max_prepared_transactions").await, "2");
            let prepare = "PREPARE TRANSACTION 'x'";
            assert_eq!(code(&mut c, prepare).await, "Refused(Prepare)");
            let count = "SELECT count(*) FROM pg_prepared_xacts";
            assert_eq!(one(&mut c, count).await, "0");
            let held = "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory'";
            assert_eq!(code(&mut c, "SELECT pg_advisory_lock(42)").await, "ok");
            assert_eq!(one(&mut c, held).await, "0", "{user}");
            assert_eq!(one(&mut c, "SHOW statement_timeout").await, "30s");
            assert!(one(&mut c, "SHOW search_path").await.contains("public"));
            assert_eq!(code(&mut c, "INSERT INTO own VALUES (1)").await, "25006");
            assert_eq!(one(&mut c, "SELECT count(*) FROM own").await, "0");
            // Only a plan, whatever stands in the text.
            assert_eq!(code(&mut c, &explain("SELECT 1").unwrap()).await, "ok");
            for s in ["(ANALYZE) SELECT 1", "ANALYZE SELECT 1"] {
                assert_eq!(code(&mut c, &explain(s).unwrap()).await, "42601", "{s}");
            }
        }
        // The known holes of an administrator: this is why the strip says so.
        let mut c = open(at, "postgres").await;
        for sql in [
            "DO $$ BEGIN EXECUTE 'COPY (SELECT 1) TO PROGRAM ''cat >/dev/null'''; END $$",
            "SELECT lo_export(1, '/tmp/x')",
            "SELECT pg_read_file('/etc/hostname')",
            "SELECT pg_reload_conf()",
        ] {
            println!("as administrator {}: {sql}", code(&mut c, sql).await);
        }
    });
}

#[test]
#[ignore = "needs real servers"]
fn values_are_the_servers_own_text() {
    each(async |version, at| {
        let mut c = open(at, "shadowed").await;
        for (sql, want) in [
            (
                "12345678901234567890.1234567890123456789::numeric",
                "12345678901234567890.1234567890123456789",
            ),
            ("'NaN'::numeric", "NaN"),
            (
                "0.1::float8 + 0.2::float8",
                // 17 digits, or the shortest that is exact from version 12 on.
                match version {
                    10 => "0.300000000000000044",
                    _ => "0.30000000000000004",
                },
            ),
            ("'-Infinity'::float4", "-Infinity"),
            (
                "'2026-12-31 23:59:59.123456+00'::timestamptz AT TIME ZONE 'UTC'",
                "2026-12-31 23:59:59.123456",
            ),
            ("'infinity'::date", "infinity"),
            ("'0044-03-15 BC'::date", "0044-03-15 BC"),
            (
                "'1 year 2 months -3 days 04:05:06.7'::interval",
                "1 year 2 mons -3 days +04:05:06.7",
            ),
            ("ARRAY[1, NULL, 3]", "{1,NULL,3}"),
            (
                "ARRAY['a b', '', 'NULL', '\"']",
                r#"{"a b","","NULL","\""}"#,
            ),
            ("ARRAY[[1,2],[3,4]]", "{{1,2},{3,4}}"),
            ("'\\x00ff10'::bytea", "\\x00ff10"),
            ("'{\"a\": [1, null]}'::jsonb", "{\"a\": [1, null]}"),
            ("int4range(1, 5)", "[1,5)"),
            ("'10.0.0.0/8'::cidr", "10.0.0.0/8"),
            ("'2001:db8::1'::inet", "2001:db8::1"),
            ("'08:00:2b:01:02:03'::macaddr", "08:00:2b:01:02:03"),
            ("B'1010'", "1010"),
            ("true", "t"),
            ("'so \"so\"'::public.mood", "so \"so\""),
            ("ROW(1, 'x y')::public.pair", "(1,\"x y\")"),
            ("9::public.small", "9"),
            ("'a fat cat'::tsvector", "'a' 'cat' 'fat'"),
            ("point(1.5, -2)", "(1.5,-2)"),
            ("'<a>1</a>'::xml", "<a>1</a>"),
            (
                "'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11'::uuid",
                "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
            ),
            ("'Привет 世界 😀'", "Привет 世界 😀"),
            ("E'a\\tb\\x01'", "a\tb\u{1}"),
            ("''", ""),
            ("NULL", "NULL"),
            ("(-32768)::int2", "-32768"),
        ] {
            assert_eq!(
                one(&mut c, &format!("SELECT {sql}")).await,
                want,
                "{version}: {sql}"
            );
        }
        let p = page(
            &mut c,
            "SELECT repeat('é', 100000) AS long, NULL::text, ''::text",
        )
        .await;
        let long = p.rows[0][0].as_ref().unwrap();
        assert!(long.is_cut() && long.whole == 200_000 && !long.odd);
        assert!(p.rows[0][1].is_none() && p.rows[0][2].is_some());
        // As many columns as a result can have.
        let many = (0..1664)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let p = page(&mut c, &format!("SELECT {many}")).await;
        assert_eq!((p.rows[0].len(), p.columns.unwrap()[1663].kind), (1664, 23));
        let p = page(&mut c, "SELECT set_config('datestyle', 'SQL', true), now()").await;
        assert!(p.other_format);
        // Nothing in a row, no row, no columns.
        assert_eq!(
            page(&mut c, "SELECT").await.columns.map(|c| c.len()),
            Some(0)
        );
        assert_eq!(page(&mut c, "SELECT 1 WHERE false").await.rows.len(), 0);
        assert!(
            page(&mut c, "DO $$ BEGIN RAISE NOTICE 'hello'; END $$")
                .await
                .notices
                .len()
                == 1
        );
    });
}

#[test]
#[ignore = "needs real servers"]
fn a_result_is_held_for_its_time_only() {
    each(async |version, at| {
        let mut c = open(at, "app").await;
        let mut watch = open(at, "postgres").await;
        let locks = "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a USING (pid) \
             WHERE a.usename = 'app' AND l.relation::regclass::text LIKE '%Odd%'";
        let sql = look("public", "Odd \"name\"; --").unwrap();
        let p = page(&mut c, &sql).await;
        assert_eq!((p.rows.len(), &p.end), (1000, &End::More));
        assert_ne!(one(&mut watch, locks).await, "0", "held");
        assert_eq!(
            c.more(&limits()).await.ok().map(|p| p.rows.len()),
            Some(1000)
        );
        let last = c.more(&limits()).await.ok().unwrap();
        assert_eq!((last.rows.len(), last.end), (1000, End::More));
        assert_eq!(
            c.more(&limits()).await.ok().unwrap().end,
            End::All("SELECT 0".into())
        );
        assert_eq!(
            one(&mut watch, locks).await,
            "0",
            "free after the last page"
        );
        page(&mut c, &sql).await;
        c.release().await.unwrap();
        assert_eq!(one(&mut watch, locks).await, "0", "free after the release");
        // A client that does nothing any more: the server ends it by itself, one second and five later.
        let short = Limits {
            hold: Duration::from_secs(1),
            ..limits()
        };
        c.run(&sql, &short).await.ok().unwrap();
        match tokio::time::timeout(Duration::from_secs(12), c.idle()).await {
            Ok(Fail::Server(e)) => {
                assert_eq!(
                    (e.code.as_str(), e.is_fatal()),
                    ("25P03", true),
                    "{version}"
                );
            }
            _ => panic!("still open"),
        }
        assert_eq!(one(&mut watch, locks).await, "0");
    });
}

#[test]
#[ignore = "needs real servers"]
fn a_statement_is_stopped_and_a_cut_link_isnt_the_end_of_it() {
    each(async |_, at| {
        let mut c = open(at, "app").await;
        let (key, tls) = (c.cancel.clone().unwrap(), tls());
        let stop = async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let s = TcpStream::connect(at).await.unwrap();
            cancel(Box::new(s), tls.as_ref(), &key).await.expect("sent");
        };
        let sleep = limits();
        let (r, ()) = tokio::join!(c.run("SELECT pg_sleep(20)", &sleep), stop);
        match r {
            Err(Fail::Server(e)) => assert!(e.is_cancelled()),
            _ => panic!("not stopped"),
        }
        assert_eq!(one(&mut c, "SELECT 1").await, "1", "the connection is good");
        // The server's own clock.
        let short = Limits {
            statement: Duration::from_secs(3),
            ..limits()
        };
        match c.run("SELECT pg_sleep(20)", &short).await {
            Err(Fail::Server(e)) => assert!(e.is_cancelled()),
            _ => panic!("no end"),
        }
        // The link is gone in the middle: it runs on, up to its limit.
        let mut watch = open(at, "postgres").await;
        let running = "SELECT count(*) FROM pg_stat_activity WHERE query LIKE 'SELECT pg_sleep(21)%' AND state = 'active'";
        let given_up = c.run("SELECT pg_sleep(21)", &short);
        assert!(
            tokio::time::timeout(Duration::from_millis(700), given_up)
                .await
                .is_err()
        );
        drop(c);
        assert_eq!(
            one(&mut watch, running).await,
            "1",
            "the server doesn't know yet"
        );
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert_eq!(one(&mut watch, running).await, "0");
    });
}

#[test]
#[ignore = "needs real servers"]
fn the_tree_is_read_and_no_trap_is_sprung() {
    each(async |_, at| {
        for user in ["app", "shadowed"] {
            let mut c = open(at, user).await;
            let l = limits();
            let schemas = read(&mut c, &Branch::Schemas, &l)
                .await
                .unwrap_or_else(|e| panic!("{}", why(&e)));
            let has = |name: &str, system| {
                let want = Leaf::Schema {
                    name: name.into(),
                    system,
                };
                schemas.leaves.contains(&want)
            };
            assert!(has("public", false) && has("pg_catalog", true) && !schemas.more);
            let schema = String::from("public");
            let relations = |find: &str| Branch::Relations {
                schema: schema.clone(),
                find: find.into(),
            };
            let all = read(&mut c, &relations(""), &l).await.ok().unwrap().leaves;
            assert!(all.iter().any(|l| matches!(
                l,
                Leaf::Relation {
                    kind: Relation::View,
                    ..
                }
            )));
            let found = read(&mut c, &relations("ODD \"n"), &l)
                .await
                .ok()
                .unwrap()
                .leaves;
            let [Leaf::Relation { name, .. }] = &found[..] else {
                panic!("{}", found.len())
            };
            let relation = name.clone();
            assert_eq!(relation, "Odd \"name\"; --");
            let of = Branch::Columns {
                schema: schema.clone(),
                relation: relation.clone(),
            };
            let columns = read(&mut c, &of, &l)
                .await
                .unwrap_or_else(|e| panic!("{}", why(&e)))
                .leaves;
            let want = Leaf::Column {
                name: "a b".into(),
                kind: "numeric(10,2)".into(),
                required: true,
                key: false,
            };
            assert!(columns.len() == 3 && columns[1] == want);
            assert!(matches!(&columns[0], Leaf::Column { key: true, .. }));
            let indexes = Branch::Indexes { schema, relation };
            assert_eq!(
                read(&mut c, &indexes, &l).await.ok().unwrap().leaves.len(),
                2
            );
            assert_eq!(code(&mut c, "SELECT 1").await, "ok");
        }
    });
}

#[test]
#[ignore = "needs a PgBouncer"]
fn nothing_leaks_through_a_pooler() {
    let Ok(at) = std::env::var("MYX_DB_POOL") else {
        panic!("MYX_DB_POOL");
    };
    let rt = (tokio::runtime::Builder::new_current_thread())
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        // One server connection behind it, lent by the transaction.
        let mut a = as_user(&at, None, "app")
            .await
            .unwrap_or_else(|e| panic!("{}", why(&e)));
        for sql in [
            "SET statement_timeout = 1234",
            "SET search_path = trap",
            "SELECT 1",
            "SELECT pg_advisory_lock(7)",
        ] {
            assert_eq!(code(&mut a, sql).await, "ok");
        }
        // Then `psql` in the workflow gets the same server connection and must find the usual settings and no lock.
    });
}
