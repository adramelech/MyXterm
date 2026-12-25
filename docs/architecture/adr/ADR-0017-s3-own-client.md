# ADR-0017: S3 is our own small client on hyper 1 and `myxterm-tlstrust`, not the AWS SDK

Status: accepted for the protocol crate (2026-12-25); stage 2a had an independent
review, and the changes after it are below. Feature: PROTO-007.
Stage 1 is `crates/s3`, stage 2a (below) the file engine's back end, the sign-in and the session record, stage 2b the app. The
protocol crate and the engine ran against four servers in the lab (docs/testing/S3_LAB_2026-12-25.md).

## Context
S3 and compatible storage (MinIO, Ceph, Wasabi, R2, B2) should become a remote side of the file manager. What the
client has to do, from the constitution and the FTP reviews: never replace or delete an object unasked, say when an
outcome is unknown, one TLS policy for the whole app (`tlstrust`: OS trust, pins, "changed" is a hard stop), keys that
never leak, bounded memory and answers, nothing running while idle, no crypto of our own.

## Options
Crate counts were measured on 2026-12-25 with `cargo tree -e normal,build` for aarch64-apple-darwin, each crate alone;
"new" = not in our `Cargo.lock` before.

| Option | Crates | New | Notes |
|---|---|---|---|
| **hyper 1 + hyper-util (`tokio` types only)** | 17 | **5** | `hyper hyper-util httparse want try-lock`, all MIT |
| `aws-sdk-s3` 1.167 | 153 | 40 | Apache-2.0; own HTTP and TLS stack, configurable connector |
| `object_store` 0.14 (aws) | 137 | 17 | on `reqwest`; no bucket list, no version of a copy's outcome |
| `rust-s3` 0.39 | 144 | 29 | MIT; on `reqwest`, own root handling |
| `rusty-s3` 0.12 | 65 | 4 | BSD-2; only signs URLs, the transport stays ours |

- **AWS SDK**: the most complete, and it would track new AWS features. Against it: 40 more crates to audit, retry and
  region logic that decides by itself what is repeated, checksum defaults that some compatible servers refuse, and its
  TLS set-up would have to be replaced to go through `tlstrust` with typed "untrusted"/"changed" errors. What we need of
  S3 is about 15 requests.
- **object_store, rust-s3**: bring `reqwest` and hide exactly the details that matter here (was the write enforced,
  may it have happened, which keys were dropped from a listing).
- **rusty-s3**: signatures in the URL (they end up in proxy and server logs), and the hard part, the transport and the
  outcome logic, would be ours anyway.
- Binary size: **not measured** for any option; the crate isn't linked into the app yet. To be recorded in stage 2.

## Decision
`crates/s3` (`myxterm-s3`, `forbid(unsafe_code)`, about 3,400 lines without tests and comments).

**Signature.** SigV4 is a documented construction over HMAC-SHA256; `hmac` 0.13 and `sha2` 0.11 (already in the lock
file) do the cryptography, `sign.rs` builds the strings. It is tested with the four worked examples of the S3
documentation, and every integration test checks it again with a second implementation over the bytes on the wire.
Header signatures only, never in the URL. The payload is always hashed and signed, over TLS too, so the server itself
refuses a body that isn't the one that was read. `md-5` is used for `Content-MD5` of DeleteObjects only (required).

**Transport.** HTTP/1.1 through hyper, whose connection future is polled by the operation itself: no task is spawned,
dropping an operation closes its socket, an idle client has no task or timer (tested). Up to four finished connections
are kept for the next request and not used after 15 s; their sockets close then on next use, on
`close_idle_connections`, or with the client.

**Where a signature may go.** Only to the host of the endpoint. Redirects are never followed and `Location` is never
read. A region named in an error is used once: for AWS it must have the shape of a region of the same partition, and
the new host is composed from it; for other servers only the signature changes. `http://` needs the typed
`Security::Unencrypted`; the app asks first. A certificate pin needs path-style addressing, because each bucket's host
name would be another server.

**Writes.** "Must not exist" (the default) looks with HEAD first *and* sends `If-None-Match: *`; the result says
whether the server is known to enforce it (AWS documents it for PutObject, CompleteMultipartUpload and CopyObject) or
whether it was only checked before. HTTP 501 becomes a typed "unsupported"; the caller may then choose
`CheckedBefore`. A server that silently ignores the header can't be recognised without writing, so there is an explicit
probe for a "test connection" button. Files up to one part (8 MiB) are one PUT; larger ones are uploaded part by part
with one part in memory. An error or cancel aborts the upload; what couldn't be aborted is returned and can be aborted
later by its ID. Uploads of other programs are never listed or touched.

**Repeating.** Reads and parts of our own upload are repeated up to three times with backoff. PUT, Create, Complete and
Copy are never repeated by the client, and a lost answer is `OutcomeUnknown`. Deletes are repeated only when the server
certainly didn't act: a blind second DELETE could remove an object somebody wrote in between.

**Rename** is copy, check (size and version of the new object), check of the source's version, delete (with `If-Match`
on AWS). A copy that would silently lose something is refused: tags in a copy by parts, a website redirect; and a
rename of an object under a retention lock.

**Listings.** `encoding-type=url`; keys that aren't valid text, or have empty, `.`, `..`, backslash or control
characters in a path part, are counted with escaped samples. Limits end in `truncated`, never in a shorter folder.

**Checksums.** Storing a SHA-256 with the object (`x-amz-checksum-sha256`) and checking downloads with it is on for
AWS and off elsewhere, because compatible servers differ. Without it a download is checked by its length only.

## Stage 2a: S3 in the file engine (2026-12-25)
`crates/files/src/s3.rs` (back end), `s3_signin.rs` (sign-in), `crates/sessions/src/s3.rs` (record). Paths are
`/bucket/key`. Where a question had two reasonable answers, the one that can't lose data was taken.

**Uploads are staged, not emulated.** `Caps::staged_upload`: the bytes go to the upload of the final name, and nothing is
visible until the commit. A temporary key plus a copy would cost the transfer twice, would lose metadata, and would only
move the race to the copy. The commit carries the condition: "must not exist" for a free name, "exactly this ETag" for
a replacement the user approved. If the object appeared or changed, the engine decides about it as it is now: the
question again, or the standing choice, at most three times; the bytes are sent anew. A pipe that merely ends never
counts as a complete file: its end is accepted only after the commit was given.

**Servers that refuse conditions** (501) get one more attempt with a look right before the commit. Those that ignore them
can't be told apart, so `Commit::Object` is said only after this connection saw a refusal; before that, and on every
upload to a well-behaved server too, it is `Commit::ObjectChecked`. The condition is sent in both cases. A probe that
writes a test object into the user's bucket just for a better word was not worth it.

**Lost answers.** `Stop::Unknown` and `Event::TransferUnknown` are an outcome of their own: not done, not failed, and never
repeated by the queue (only a timeout before the commit is, after a clean abort). A move keeps its source. The multipart
upload of such a commit is not aborted at the end either, because the server may still be putting it together. All other
open uploads are aborted, with 10 seconds for it when the connection closes; what couldn't be aborted is named with its
upload ID, also after a cancel.

**Versions.** `Meta::version` holds the ETag, and `Seen` compares size, time and version, so an object replaced by one of the
same size in the same second counts as changed. SFTP, FTP and SCP have no version and compare as before. Downloads read
with `If-Match`; after a break they go on from the same version only. A moved object is deleted only in the version that
was downloaded. AWS enforces that; elsewhere it is looked up right before, which leaves a short window.

**Verification.** Every part carries its SHA-256 in the signature, so the server checks what it receives. SHA-256 is said only
when the server stores one for the whole object (expected on AWS only); otherwise it is the size, with that reason.

**Names.** Of an object and a folder with one name, the object is shown if it has content, else the folder; the other is
counted as not shown. A folder that doesn't exist looks like an empty one, because S3 can't tell them apart.

**Refused**: renaming a folder (S3 would need a copy and a delete per object, and a break leaves half under each name; moving
through this computer works), creating, renaming and deleting buckets, deleting a folder marker that holds data, permission
bits, in-place writes, editing (needs SFTP).

**Sign-in** is one signed request: the start folder's listing with two keys, or the list of buckets. The certificate comes
first. Stored keys follow the FTP rules (host, "ask first", PROD, unencrypted only if marked). The secret is never sent,
even over http, but the data, the key ID and a session token are readable there, so http counts as unencrypted. "Ask
first" holds for one connection, because every request is signed. Keys with a session token aren't remembered. Nothing
signs in again by itself; a key that is refused later ends the connection and is marked. A wrong region is no refusal of
the key, and neither is "access denied", which Garage answers to a wrong secret: marking a good key would be worse.

**Two at a time** (`caps.concurrent_ops`) is on: each request has its own connection. A rename is one copy on the server and
holds browsing until it is done; closing the tab stops it.

**The record** says "AWS" or "custom" and "https" or "plain" in words, and both the service and the region must be there. One
that lost its server name is invalid, not a session for AWS. The file becomes version 5; older builds refuse it whole.

**Not in stage 2a**: content types (the server's default applies); keeping the local date (S3 has only its own);
metadata of a replaced object (it is a new object); storing session tokens.

## After the review of stage 2a (2026-12-25)
Where this differs from the text above, this counts.

**Encryption settings.** A copy sends the source's `x-amz-server-side-encryption`, KMS key ID and bucket-key flag, and the HEAD
that confirms the copy must show them again; otherwise a rename keeps the source. Encryption with a key only the client has is
refused (`CopyWouldLose`).

**A replaced object keeps its settings**: content type, cache control and the other standard headers, own metadata, storage class,
encryption. `Content-Encoding` too: for a file that was downloaded and put back that is right; for somebody who replaces a
gzipped object with a plain file it isn't, but dropping it breaks the first case without a word. Tags can't be sent along
without a further permission: the upload goes on, and `Event::SettingsLost` names them. New objects get a content type from a small
table of extensions, and no character set, because the name doesn't tell it.

**"Enforced" needs a proof of its own** for each request (PUT, Complete, Copy) and each condition ("must not exist", "still this
version"): a 412 seen on this connection, or AWS's documentation. Six states instead of three. A 501 to a conditional write
is a suspicion only; conditions are written off when the same write then works without one. Before, a 501 about a storage class
turned them off for good.

**A look that is denied is never a free name.** The server's enforcement was the reason to accept it, but on AWS that is known
from documentation only, and for a rename the next step deletes the source. Now a listing of exactly that name decides (a key
may be allowed to list and not to read); if that is denied too, the write is refused with the server's words. Price: a write-only
key ("drop box") without the right to list can't upload.

**Conditional DELETE** goes to every server. If it answers 501 or 400, the version is looked up once more and the plain DELETE
follows; the connection remembers that. A server that ignores the header leaves the short window described above.

**Not written** is said after a failed commit only if the upload is gone *and* the name still shows what it showed before. A
cancel before the first byte of the commit left is an ordinary cancel.

**Leftovers.** An upload with an unknown end, or one that couldn't be aborted, is told as `Event::UnfinishedUpload` with its ID
instead of an ID in a sentence. After the commit timeout, or when the connection closes, the server is asked (ListParts) whether it
still has the upload; if so it is aborted, and the result is told. An abort then can only stop our own new object from
appearing, and the user was told "unknown"; parts nobody knows of would be paid for every month. `Files::remove_unfinished` does
it at once. Remembering them across restarts is still to be done.

**A rename has its own stop** (`Files::cancel_operation`). Making it an item of the queue is still to be done.

**Names a disk takes for one** (macOS and Windows: `Report.txt` and `report.txt`; macOS also `é` in its two forms). This is in the
common code, so for SFTP, FTP and SCP too. A batch remembers which local files it saved and from where, by the file's identity on
the disk and not by comparing names, because only the disk knows its rules. A second remote file that would replace one of them
fails, whatever was answered about existing files, and a move keeps it on the server. Refusing was chosen over saving it as
"name (1)": in a folder that is copied for its structure a silently changed name is found late, a listed failure at once. The
standing answer "keep both" still gives both. Two folders with such names are merged, with the same rule for their files. The
mirror case, an upload to a server that folds names, isn't covered.

**Plain http** needs `S3Login::plain_http_confirmed`; without it the sign-in ends before the vault is opened or anything is sent.

**The region in use** is in `S3SignedIn::region`, and `Event::S3Region` tells it for a bucket in another one.

**AWS is not verified.** There is no account to test with. What is true for AWS only from its documentation: enforcement is assumed
from the start, checksums are stored and checked, `x-amz-mp-object-size`. None of the paths that delete or replace depend on it
alone: each has its own look before. "Amazon S3" as a choice in the app should say so until a run against a real bucket.

## Stage 2b: S3 in the app (2026-12-25)
**One sign-in state for FTP and S3**, in `crates/file-login`: no UI types, no text, no process. It holds the target, the open
question, the pins and the agreements, and hands the engine a login only when every question before it was answered. The
order is fixed: without encryption, who signs in, certificate, bucket. The app draws it and has one card for each question.

**No guess about where a session goes.** The editor asks "S3-compatible server" or "Amazon S3" instead of taking an empty
server name for Amazon, because one that got lost must not send the key's signature there.

**A pin only where it can hold**: https and path-style addressing. With the bucket in the host name, and for AWS, the card shows
the certificate and has no Trust button. Pins have the scope `s3`; an FTPS pin of the same server isn't one for S3. Consent to
http is kept per session, address and protocol, and on PROD not at all.

**An unknown outcome can't be retried**, one by one or with the others: the row has "Show" (its folder) and no Retry. When the
connection ends, every upload that was under way is unknown until the engine that ends it says what came of it; how much had
been sent tells nothing (an empty file, a slow answer). The app keeps listening to an engine it gave up, for that and for
unfinished uploads; what it says changes nothing about the connection that is open. For this the numbers of transfers are
unique in the process.

**What S3 has not** (`file_login::s3_refuses`) is refused before anything is sent: buttons are off and a key says why.

**"Guarded" or "checked before"** (`Commit::Object`, `ObjectChecked`) is said once, in the connection's line, not per file, and
the weaker word stays: the proof for one kind of upload is none for another.

**What the engine tells since its review**: the strip shows the region of the open bucket as the server gave it. A rename and what
unfinished uploads left are rows above the transfers, with "Stop" and "Remove"; the upload's ID is not shown, because
nobody can do anything with it here. The engine's own refusal of plain http puts the question again.

**Leftovers have an owner** until the parts are gone. The engine that made them tries again by itself and when it closes; a new
connection to the same server adopts them after its first listing; closing the tab or quitting names them and is asked about.
Quitting waits up to 5 s for the engines. A row says "MyXterm removes them" only while an engine really does. At most 100 rows per
tab; more are counted. Removing takes two presses, because a file the server is still putting together would never appear.

**A rename is a copy and a delete.** The name field says so with the size. On PROD the first Enter names the server, the folder
and both names, the second starts it. What went wrong is a row that stays, not a message.

**Who signs in** is the credential's own access key ID, not the session's. It is read before the question that names it, after
the consent for http, and the editor shows a difference. IDs are shown whole or cut in the middle, eight characters on each side:
keys of one account often begin alike.

**A connection that ends by itself** (refused key, other certificate) leaves the keyboard where it was, with nothing to press by
accident. A certificate that changed in mid-session can't be trusted from its card; the next connection asks before anything is
sent.

**The bucket card takes the secret key too.** Some servers answer "access denied" to a wrong secret. An empty field means the key
from before. One that is typed takes the place of a typed one, with its "Remember"; in place of a saved one it is not remembered.

**Still to be done in the app**: leftovers across restarts; keys for the queue's "Pause" and "Retry failed".

## Consequences
- We own the protocol's edge cases, and new AWS features come only when we write them.
- Not in stage 1: parallel parts (large uploads over a long line are slower than with the AWS CLI), files over
  10,000 × 64 MiB (625 GiB), proxies, AWS profiles, SSO and role assumption (a session token can be given), SSE-C,
  versions, tags, access lists, anonymous access, ISO and European Sovereign partitions (as a custom endpoint only).
- If the answer to CreateMultipartUpload is lost, an empty upload without a known ID can stay on the server. A
  lifecycle rule for incomplete uploads is the only general remedy.
- The access key's secret and token are zeroed where this crate holds them. The token and the signature also pass
  through hyper's buffers, which are not.
- On a server that ignores conditions, another program can still write between the last look and our write. That is
  reported as `Guarantee::CheckedBefore`, not prevented.
- The staggered connect (`conn.rs`) repeats about 40 lines of `myxterm-ftp`; to be shared after that branch is merged.
- **Not verified**: AWS, MinIO, Ceph, Wasabi, R2 and B2; HTTPS to a real server; Windows and Linux.

## Sources
Read on 2026-12-25 at docs.aws.amazon.com, Amazon S3: "Signature Calculations for the Authorization Header", "Prevent
object overwrites with conditional writes", "Checking object integrity for data uploads", "Multipart upload limits",
"Naming Amazon S3 objects", "Bucket naming rules", and the API reference of the operations used; IAM: "Create a signed
AWS API request".
