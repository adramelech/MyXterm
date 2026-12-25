# ADR-0017: S3 is our own small client on hyper 1 and `myxterm-tlstrust`, not the AWS SDK

Status: accepted for the protocol crate (2026-12-25); the independent review is still to be done. Feature: PROTO-007.
Stage 1 is `crates/s3` only. Nothing in the app uses it yet. It ran against four servers in the lab (docs/testing/S3_LAB_2026-12-25.md).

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
