# Security policy

MyXterm handles SSH keys, passwords and access to production infrastructure, so security reports get top priority.

## Reporting a vulnerability
- **Preferred:** GitHub private vulnerability reporting ("Report a vulnerability" on the Security tab of this repository).
- **Alternative:** email **p.s.adramelech@gmail.com** with the subject `SECURITY: <short summary>`.
- Please don't open a public issue for security problems.

Include the affected version or commit, platform, steps to reproduce, impact, and any proof of concept. Never send real credentials,
private keys or customer data; use synthetic values.

## What to expect
- Acknowledgement within **3 business days**, and an initial assessment within **10 business days**.
- Coordinated disclosure: we agree on a timeline (normally ≤ 90 days), publish a GitHub Security Advisory, and credit you unless you prefer otherwise.
- Fixed issues receive a permanent regression test.

## Supported versions
The latest stable release and the previous minor release receive security fixes. The first stable release is 0.1.0; its release candidates (0.1.0-rc.N) no longer do: update to 0.1.0.

## Scope
In scope: the MyXterm application, its update mechanism and signing, release artifacts, and this repository's CI.
Out of scope: vulnerabilities in remote servers you connect to, and third-party dependencies (please report those upstream, and tell us if MyXterm is affected).

## Threat model
What MyXterm defends, against whom, what is tested and what is still open: [`docs/security/THREAT_MODEL.md`](docs/security/THREAT_MODEL.md)
(the whole application) and [`docs/security/VAULT_THREAT_MODEL.md`](docs/security/VAULT_THREAT_MODEL.md) (the encrypted vault file).

## Update signing
Release update metadata will be signed with an ed25519 release key, whose rotation is authorized by an offline root key
(see `docs/architecture/UPDATE_SYSTEM.md`). If you suspect a signing key is compromised, report it immediately through the channels above.
