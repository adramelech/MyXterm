# A database behind an SSH host (preview)

PostgreSQL 10 and newer, read only. With an SSH tab in front, open the command palette and choose
**Database of this host…**. A new tab asks for the database's host and port as the SSH host sees them (often `localhost` and 5432), the
account, its password and the database.

The connection goes through the terminal's own SSH connection. No port is opened on your computer, and nothing connects before you press
**Connect**. If the terminal's connection ends, the database tab ends with it; it never connects again by itself. The rows that were loaded
stay.

## What you can do

| | |
|---|---|
| Tables | The list at the left: schemas, tables and views, their columns and indexes. A double click or Enter on a table writes `SELECT * FROM …` into the field. It isn't run. |
| Run a statement | ⌘Enter (macOS), Ctrl+Enter (Windows, Linux) or **Run**. The whole field is one statement. |
| See how it would run | **Show plan** puts `EXPLAIN` in front. The statement itself doesn't run. |
| Stop it | **Stop** or Esc asks the server to stop. |
| More rows | The first 1000 come at once, **Next 1000 rows** brings more. The open result is closed after a minute (PROD: 30 seconds), so that it doesn't get in the server's way; then run the statement again. |
| Look at a value | Click it: the whole value stands below the grid. A missing value says NULL, an empty text says so. |
| Take rows along | **Copy rows** for a spreadsheet, **Save as CSV…** for a file. Both take the loaded rows only. Text that a spreadsheet would run as a formula gets an apostrophe in front, unless you choose **Exactly as stored**. |
| Earlier statements | Alt+↑ and Alt+↓ (macOS: ⌥↑ and ⌥↓) in the field. They are kept until you close the tab, never on disk. |

Limits: a statement may run 30 seconds, and the connection is closed when the server says nothing for 40 seconds. A result has at most 100 000 rows or 64 MB, and of a very long value only the beginning is loaded; the
tab says so in each case.

## What "read only" means, and what it doesn't

Each statement runs in a transaction of its own that the server itself keeps read only, and that is always undone at the end. So `SET` has no
effect on the next statement, and `BEGIN`, `COMMIT`, `PREPARE` and `COPY` aren't run. Advisory locks that a statement took are given back when it is
undone.

This protects against mistakes. It isn't a wall. With a statement that only reads, **every** account can:

- stop a statement or end a connection of the same account (`pg_cancel_backend`, `pg_terminate_backend`). That may be the application's own, if
  you signed in with its account;
- lock a table with `LOCK TABLE`, as far as its rights go. While it waits for the lock, up to 5 seconds, other statements on that table wait
  behind it; once it has the lock, they wait until the statement is undone;
- keep the server busy with a heavy `SELECT`, on PROD too.

And beyond that:

- An administrator's account can write files, start programs or stop other people's sessions with a statement that only reads. The bar over the tab
  then says **READ-ONLY GUARD · ADMIN ACCOUNT**.
- A function that somebody wrote for the server may do things outside the transaction.
- Opening a view runs what its owner wrote into it, with your rights where the view says so.

For real protection, sign in with an account that may only read.

## Who is at the other end?

The bar names the account and the database as the server says them, then the address that you typed and the SSH host it is reached from. Before
each statement MyXterm asks the server whether it is still the same one; if another answers, the statement isn't sent. When you connect again in the
same tab and another server answers, or one that no longer tells its number, MyXterm asks you first.

- MyXterm signs in with SCRAM-SHA-256 only. A server that wants the password in clear text or as MD5 gets nothing.
- With **Encrypt from the SSH host to the database (TLS)** the certificate is checked. An unknown one is shown once with its SHA-256 value; if you
  trust it, that holds for this address through this SSH host only. The box is ticked by itself unless the database is on the SSH host.
- Without it, the way from the SSH host to the database isn't encrypted.
- On PROD the bar is red, a held key runs nothing, and trusting a certificate takes two presses. If the session has no environment, tick
  **This is a production database**.

The password isn't saved, and files such as `.pgpass` aren't read.

## If it doesn't connect

- "doesn't let connections through": the SSH server forbids forwarding (`AllowTcpForwarding no` or `PermitOpen`). Its administrator can allow it.
- "couldn't reach": from the SSH host, nothing answers at this address and port.
- "doesn't offer encryption": untick TLS if the way from the SSH host to the database is safe.

Behind PgBouncer it works in transaction mode, too: neither settings nor advisory locks stay on the shared connection. MySQL and MariaDB, writing and editing rows aren't there yet.

An AI agent can't use a database tab. But an agent that you allowed to run commands on a host can start `psql` there, as before.
