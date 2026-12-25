use super::*;
use crate::known_hosts::{HostKey, HostKeyCheck, KnownHosts};
use russh::keys::ssh_key::certificate::Builder;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::{PrivateKey, PublicKey};

/// 2026-01-01.
const NOW: u64 = 1_767_225_600;
const HOST: &str = "web1.example";

fn key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

fn line(k: &PublicKey) -> String {
    PublicKey::new(k.key_data().clone(), "")
        .to_openssh()
        .unwrap()
}

/// A host certificate for key 2 by authority 1, valid a day around [`NOW`], changed by `f`.
fn cert_by(ca: u8, f: impl FnOnce(&mut Builder)) -> Certificate {
    cert_at(ca, NOW - 100, NOW + 100, |b| {
        b.cert_type(CertType::Host).unwrap();
        f(b);
    })
}

fn cert_at(ca: u8, from: u64, to: u64, f: impl FnOnce(&mut Builder)) -> Certificate {
    let mut b = Builder::new(
        vec![7; 16],
        key(2).public_key().key_data().clone(),
        from,
        to,
    )
    .unwrap();
    b.key_id("web1 key").unwrap();
    f(&mut b);
    b.sign(&key(ca)).unwrap()
}

fn good() -> Certificate {
    cert_by(1, |b| {
        b.valid_principal(HOST).unwrap();
    })
}

fn authority() -> String {
    format!("@cert-authority {HOST} {}\n", line(key(1).public_key()))
}

fn check(known: &str, c: &Certificate) -> HostCertCheck {
    KnownHosts::parse(known).check_certificate(HOST, 22, c, NOW)
}

fn unusable(known: &str, c: &Certificate) -> CertProblem {
    match check(known, c) {
        HostCertCheck::Unusable(p) => p,
        other => panic!("{other:?}"),
    }
}

fn trusted(known: &str, c: &Certificate) -> bool {
    matches!(check(known, c), HostCertCheck::Trusted { .. })
}

#[test]
fn a_good_certificate_of_the_named_authority_is_trusted() {
    let HostCertCheck::Trusted { line, exact_name } =
        check(&format!("# comment\n{}", authority()), &good())
    else {
        panic!()
    };
    assert_eq!(line.line, 2);
    assert!(exact_name);
}

#[test]
fn another_authority_or_none_is_never_trusted() {
    let c = cert_by(9, |b| {
        b.valid_principal(HOST).unwrap();
    });
    let p = unusable(&authority(), &c);
    assert!(
        matches!(&p, CertProblem::OtherAuthority { fingerprint } if fingerprint.starts_with("SHA256:"))
    );
    assert!(!p.from_named_authority());
    assert!(matches!(
        unusable("", &good()),
        CertProblem::OtherAuthority { .. }
    ));
    // The authority's key as a plain host key says nothing about certificates.
    let plain = format!("{HOST} {}\n", line(key(1).public_key()));
    assert!(matches!(
        unusable(&plain, &good()),
        CertProblem::OtherAuthority { .. }
    ));
    // An authority of another host.
    let other = authority().replace(HOST, "db.example");
    assert!(matches!(
        unusable(&other, &good()),
        CertProblem::OtherAuthority { .. }
    ));
    // Excluded by a negation.
    let not = authority().replace(HOST, "*.example,!web1.example");
    assert!(matches!(
        unusable(&not, &good()),
        CertProblem::OtherAuthority { .. }
    ));
    // One of two authorities is enough.
    let two = format!(
        "@cert-authority * {}\n{}",
        line(key(8).public_key()),
        authority()
    );
    assert!(trusted(&two, &good()));
}

#[test]
fn a_revoked_key_or_authority_beats_a_valid_certificate() {
    for (k, who) in [(1, "the authority"), (2, "the certified key")] {
        for name in [HOST, "*"] {
            let known = format!(
                "{}@revoked {name} {}\n",
                authority(),
                line(key(k).public_key())
            );
            let HostCertCheck::Revoked(fp) = check(&known, &good()) else {
                panic!("{who} under {name}")
            };
            assert_eq!(fp, fingerprint(key(k).public_key().key_data()));
        }
    }
    // Revoked for somebody else only.
    let known = format!(
        "{}@revoked db.example {}\n",
        authority(),
        line(key(1).public_key())
    );
    assert!(trusted(&known, &good()));
    // A line that can't be read might revoke this key.
    let known = format!("{}@revoked * ssh-ed25519 AAAA\n", authority());
    assert!(matches!(
        check(&known, &good()),
        HostCertCheck::Unverifiable { line: 2, .. }
    ));
}

#[test]
fn a_user_certificate_never_proves_a_host() {
    let c = cert_at(1, NOW - 100, NOW + 100, |b| {
        b.cert_type(CertType::User).unwrap();
        b.valid_principal(HOST).unwrap();
    });
    let p = unusable(&authority(), &c);
    assert_eq!(p, CertProblem::NotAHostCertificate);
    assert!(p.from_named_authority(), "its key must not be saved");
}

#[test]
fn validity_starts_with_its_first_second_and_ends_before_its_last() {
    let at = |from, to| {
        cert_at(1, from, to, |b| {
            b.cert_type(CertType::Host).unwrap();
            b.valid_principal(HOST).unwrap();
        })
    };
    assert!(trusted(&authority(), &at(NOW, NOW + 1)));
    assert_eq!(
        unusable(&authority(), &at(NOW + 1, NOW + 9)),
        CertProblem::NotYetValid { from: NOW + 1 }
    );
    assert_eq!(
        unusable(&authority(), &at(NOW - 9, NOW)),
        CertProblem::Expired { on: NOW }
    );
}

#[test]
fn a_critical_option_refuses_whatever_it_is() {
    for name in ["source-address", "force-command", "x@example.com"] {
        let c = cert_by(1, |b| {
            b.valid_principal(HOST).unwrap();
            b.critical_option(name, "v").unwrap();
        });
        assert_eq!(
            unusable(&authority(), &c),
            CertProblem::CriticalOption { name: name.into() }
        );
    }
    // Extensions are not conditions.
    let c = cert_by(1, |b| {
        b.valid_principal(HOST).unwrap();
        b.extension("x@example.com", "").unwrap();
    });
    assert!(trusted(&authority(), &c));
}

#[test]
fn the_certificate_must_name_the_host() {
    let known = format!("@cert-authority * {}\n", line(key(1).public_key()));
    let kh = KnownHosts::parse(&known);
    let ask = |principal: &str, host: &str, port| {
        let c = cert_by(1, |b| {
            b.valid_principal(principal).unwrap();
        });
        match kh.check_certificate(host, port, &c, NOW) {
            HostCertCheck::Trusted { exact_name, .. } => Some(exact_name),
            HostCertCheck::Unusable(CertProblem::OtherName { .. }) => None,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(ask("web1.example", "web1.example", 22), Some(true));
    assert_eq!(ask("web1.example", "WEB1.Example", 22), Some(true));
    // The certificate's own spelling counts, as in OpenSSH.
    assert_eq!(ask("WEB1.example", "web1.example", 22), None);
    // The port is no part of the name.
    assert_eq!(ask("web1.example", "web1.example", 2222), Some(true));
    assert_eq!(ask("[web1.example]:2222", "web1.example", 2222), None);
    assert_eq!(ask("web2.example", "web1.example", 22), None);
    assert_eq!(ask("example", "web1.example", 22), None);
    // A pattern matches, but isn't this host's own name (R1 S2).
    assert_eq!(ask("*.example", "web1.example", 22), Some(false));
    assert_eq!(ask("web?.example", "web1.example", 22), Some(false));
    assert_eq!(ask("*.example", "web1.example.net", 22), None);
    assert_eq!(ask("192.0.2.7", "192.0.2.7", 22), Some(true));
    assert_eq!(ask("::1", "::1", 2222), Some(true));

    let none = cert_by(1, |b| {
        b.all_principals_valid().unwrap();
    });
    assert_eq!(unusable(&known, &none), CertProblem::NoPrincipals);
}

/// No altered certificate passes, wherever the bit is (R1 M5, S9: the crate really verifies).
#[test]
fn any_flipped_bit_loses_the_trust() {
    let raw = good().to_bytes().unwrap();
    let (mut wrong, mut unreadable) = (0, 0);
    for i in 0..raw.len() {
        let mut b = raw.clone();
        b[i] ^= 1;
        let Ok(c) = Certificate::from_bytes(&b) else {
            unreadable += 1;
            continue;
        };
        match check(&authority(), &c) {
            HostCertCheck::Trusted { .. } => panic!("byte {i} of {} passes", raw.len()),
            HostCertCheck::Bad(BadCertificate::WrongSignature) => wrong += 1,
            _ => {}
        }
    }
    assert!(wrong > 60, "{wrong} wrong, {unreadable} unreadable");
}

#[test]
fn a_wrong_signature_refuses_only_for_the_named_authority() {
    // The authority's name with somebody else's signature.
    let forged = |ca: u8| {
        let mut raw = cert_by(ca, |b| {
            b.valid_principal(HOST).unwrap();
        })
        .to_bytes()
        .unwrap();
        *raw.last_mut().unwrap() ^= 1;
        Certificate::from_bytes(&raw).unwrap()
    };
    assert_eq!(
        check(&authority(), &forged(1)),
        HostCertCheck::Bad(BadCertificate::WrongSignature)
    );
    assert!(matches!(
        unusable(&authority(), &forged(9)),
        CertProblem::OtherAuthority { .. }
    ));
}

fn fixture(name: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/certs")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Certificates made by OpenSSH's `ssh-keygen` (tests/certs; only public halves are stored).
#[test]
fn certificates_made_by_ssh_keygen_are_checked() {
    let ask = |ca: &str, cert: &str| {
        let known = format!("@cert-authority *.example {}", fixture(ca));
        let c = Certificate::from_openssh(fixture(cert).trim()).unwrap();
        check(&known, &c)
    };
    for (ca, cert) in [
        ("ca_ed25519256.pub", "host_ca_ed25519256-cert.pub"),
        ("ca_ecdsa256.pub", "host_ca_ecdsa256-cert.pub"),
        ("ca_ecdsa384.pub", "host_ca_ecdsa384-cert.pub"),
        ("ca_ecdsa521.pub", "host_ca_ecdsa521-cert.pub"),
        ("ca_rsa2048.pub", "host_rsa-sha2-256-cert.pub"),
        ("ca_rsa2048.pub", "host_rsa-sha2-512-cert.pub"),
        ("ca_forever.pub", "host_forever-cert.pub"),
    ] {
        assert!(
            matches!(
                ask(ca, cert),
                HostCertCheck::Trusted {
                    exact_name: true,
                    ..
                }
            ),
            "{cert}: {:?}",
            ask(ca, cert)
        );
    }
    // SHA-1: the authority is right, the signature is right, and it doesn't count.
    let HostCertCheck::Unusable(p) = ask("ca_rsa2048.pub", "host_ssh-rsa-cert.pub") else {
        panic!()
    };
    assert_eq!(
        p,
        CertProblem::SignatureAlgorithm {
            algorithm: "ssh-rsa".into()
        }
    );
    assert!(p.from_named_authority());
}

#[test]
fn a_covered_host_is_covered_under_every_form_of_its_name() {
    let ca = line(key(1).public_key());
    let k = HostKey::new(key(5).public_key().clone());
    for pattern in [
        "web1.example",
        "*.example",
        "[web1.example]:2222",
        "[*.example]:2222",
    ] {
        let known = KnownHosts::parse(&format!("@cert-authority {pattern} {ca}\n"));
        assert_eq!(
            known.check(HOST, 2222, &k),
            HostKeyCheck::NotCertified(k.fingerprint()),
            "{pattern}"
        );
        assert!(matches!(known.authority_line(HOST, 2222), Some((l, true)) if l.line == 1));
        assert!(matches!(
            known.check_certificate(HOST, 2222, &good(), NOW),
            HostCertCheck::Trusted { .. }
        ));
    }
    // A line for one port says nothing about another.
    let known = KnownHosts::parse(&format!("@cert-authority [web1.example]:2222 {ca}\n"));
    assert!(matches!(
        known.check(HOST, 22, &k),
        HostKeyCheck::Unknown(_)
    ));
    assert_eq!(known.authority_line(HOST, 22), None);
    // A revoked plain key counts under both forms too (R1 S5).
    let known = KnownHosts::parse(&format!("@revoked *.example {}\n", k.to_openssh()));
    assert_eq!(
        known.check(HOST, 2222, &k),
        HostKeyCheck::Revoked(k.fingerprint())
    );
    let known = KnownHosts::parse("@revoked *.example ssh-ed25519 AAAA\n");
    assert!(matches!(
        known.check(HOST, 2222, &k),
        HostKeyCheck::Unverifiable { .. }
    ));
}

#[test]
fn a_hashed_authority_line_covers_its_host() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("kh");
    let ca = HostKey::new(key(1).public_key().clone());
    KnownHosts::add(&p, HOST, 22, &ca, true).unwrap();
    let known = format!("@cert-authority {}", std::fs::read_to_string(&p).unwrap());
    assert!(known.contains("|1|"));
    assert!(trusted(&known, &good()));
}

#[test]
fn an_unreadable_authority_line_still_covers_the_host() {
    let known = KnownHosts::parse(&format!("@cert-authority {HOST} ssh-ed25519 AAAA\n"));
    let k = HostKey::new(key(5).public_key().clone());
    assert!(matches!(
        known.check(HOST, 22, &k),
        HostKeyCheck::NotCertified(_)
    ));
    assert!(matches!(known.authority_line(HOST, 22), Some((_, false))));
}

#[test]
fn saving_and_replacing_under_an_authority() {
    let d = tempfile::tempdir().unwrap();
    let k = HostKey::new(key(5).public_key().clone());
    let ca = line(key(1).public_key());
    for pattern in ["web1.example", "[web1.example]:2222"] {
        let p = d.path().join("kh");
        std::fs::write(&p, format!("@cert-authority {pattern} {ca}\n")).unwrap();
        // The ordinary call never writes under an authority (R1 S4).
        assert!(KnownHosts::add(&p, HOST, 2222, &k, false).is_err());
        KnownHosts::add_under_authority(&p, HOST, 2222, &k, false).unwrap();
        let files = vec![p.clone()];
        let known = KnownHosts::load(&files).unwrap();
        assert_eq!(known.check(HOST, 2222, &k), HostKeyCheck::Known);
        // … and can't get past the other refusals.
        let other = HostKey::new(key(6).public_key().clone());
        assert!(KnownHosts::add_under_authority(&p, HOST, 2222, &other, false).is_err());
        // A changed key under an authority line is not replaced from here (R1 M1).
        let e = KnownHosts::plan_replace(&files, HOST, 2222, &other).unwrap_err();
        assert!(e.to_string().contains("marker line"), "{pattern}: {e}");
    }
}

#[test]
fn a_user_certificate_is_described_in_words() {
    let c = parse_user_certificate(&fixture("user_forced-cert.pub")).unwrap();
    let at = |user, now| UserCertificate::of(&c, "id-cert.pub".into(), user, now);
    let ok = at("ops", NOW);
    assert_eq!(ok.doubt, None);
    assert_eq!(
        ok.used_text(),
        "Signed in with the certificate \"forced\" (id-cert.pub), for alice, ops, valid until 2099-12-31 00:00 UTC; \
         it runs only the command uptime -p; it works only from 192.0.2.0/24; it allows no terminal."
    );
    assert!(
        ok.refused_text().contains("may not trust the authority"),
        "{}",
        ok.refused_text()
    );
    assert!(ok.refused_text().contains("works only from 192.0.2.0/24"));
    let other = at("bob", NOW);
    assert_eq!(other.doubt, Some(CertDoubt::OtherPrincipal));
    assert!(
        other
            .refused_text()
            .ends_with("It is for alice, ops and you sign in as bob: this may be why.")
    );
    let late = at("ops", 4_200_000_000);
    assert_eq!(late.doubt, Some(CertDoubt::Expired));
    assert!(
        late.refused_text()
            .contains("By this computer's clock it expired on 2099-12-31 00:00 UTC")
    );
    let early = at("ops", 1);
    assert_eq!(early.doubt, Some(CertDoubt::NotYetValid));
    assert!(
        early
            .refused_text()
            .contains("valid only from 2020-01-01 00:00 UTC")
    );

    let c = parse_user_certificate(&fixture("user_no_principals-cert.pub")).unwrap();
    let none = UserCertificate::of(&c, "x".into(), "ops", NOW);
    assert_eq!(none.doubt, Some(CertDoubt::NoPrincipals));
    assert!(none.refused_text().contains("names nobody"));
    let c = parse_user_certificate(&fixture("user_rsa_many-cert.pub")).unwrap();
    assert_eq!(
        CertSummary::of(&c).names(),
        "u1, u2, u3, u4, u5, u6, u7, u8 and 192 more"
    );
}

#[test]
fn only_a_user_certificate_that_survives_reencoding_is_loaded() {
    assert_eq!(
        parse_user_certificate(&fixture("host_forever-cert.pub")),
        Err(CertFileProblem::HostCertificate)
    );
    assert_eq!(
        parse_user_certificate(&fixture("ca_ed25519256.pub")),
        Err(CertFileProblem::Unreadable)
    );
    assert_eq!(
        parse_user_certificate("rubbish"),
        Err(CertFileProblem::Unreadable)
    );
    let d = tempfile::tempdir().unwrap();
    assert_eq!(
        load_user_certificate(&d.path().join("none")),
        Err(CertFileProblem::NotFound)
    );
    let big = d.path().join("big");
    std::fs::write(&big, vec![b'a'; MAX_KEY_FILE_BYTES as usize + 1]).unwrap();
    assert_eq!(
        load_user_certificate(&big),
        Err(CertFileProblem::Unreadable)
    );
    assert_eq!(
        load_user_certificate(d.path()),
        Err(CertFileProblem::Unreadable)
    );
}

#[test]
fn hostile_text_in_a_certificate_is_shown_safely() {
    let c = cert_by(1, |b| {
        b.valid_principal("a\u{202e}b\nc").unwrap();
        b.critical_option("\u{1b}]0;x\u{7}", "").unwrap();
    });
    let s = CertSummary::of(&c);
    assert!(!s.names().chars().any(|c| c.is_control() || c == '\u{202e}'));
    let p = unusable(&authority(), &c).to_string();
    assert!(!p.chars().any(char::is_control), "{p:?}");
    let mut b = Builder::new(vec![7; 16], key(2).public_key().key_data().clone(), 1, 2).unwrap();
    b.cert_type(CertType::Host).unwrap();
    b.key_id("k".repeat(60_000)).unwrap();
    b.valid_principal(HOST).unwrap();
    let long = b.sign(&key(1)).unwrap();
    assert!(CertSummary::of(&long).key_id.chars().count() <= 201);
}

#[test]
fn times_are_written_as_dates_or_not_at_all() {
    assert_eq!(utc_minute(0).unwrap(), "1970-01-01 00:00 UTC");
    assert_eq!(utc_minute(951_782_400).unwrap(), "2000-02-29 00:00 UTC");
    assert_eq!(utc_minute(NOW + 3661).unwrap(), "2026-01-01 01:01 UTC");
    assert_eq!(utc_minute(LAST_DATE).unwrap(), "9999-12-31 23:59 UTC");
    assert_eq!(utc_minute(LAST_DATE + 1), None);
    assert_eq!(utc_minute(u64::MAX), None);
}

/// SSH_CERTIFICATES_CODE_R1 S4: a certificate can carry thousands of conditions; the two that matter come first.
#[test]
fn many_conditions_are_counted_not_listed() {
    let c = cert_at(1, NOW - 100, NOW + 100, |b| {
        b.cert_type(CertType::User).unwrap();
        b.valid_principal("ops").unwrap();
        for i in 0..500 {
            b.critical_option(format!("a-{i:03}"), "x".repeat(300))
                .unwrap();
        }
        b.critical_option("force-command", "x".repeat(5000))
            .unwrap();
        b.critical_option("source-address", "192.0.2.0/24").unwrap();
    });
    let u = UserCertificate::of(&c, "x".into(), "ops", NOW);
    let text = u.used_text();
    assert!(text.len() < 1500, "{}", text.len());
    assert!(u.limits[0].contains("only the command"), "{text}");
    assert!(u.limits[1].contains("192.0.2.0/24"), "{text}");
    assert!(text.contains("and 498 more conditions"), "{text}");
}

/// The authority's key is one this build can't verify with (here a 512-bit RSA key): refused, and not called forged.
#[test]
fn an_authority_key_that_cannot_be_checked_is_its_own_refusal() {
    let string = |b: &[u8]| [&(b.len() as u32).to_be_bytes()[..], b].concat();
    let mut modulus = vec![0u8, 0xc1];
    modulus.extend([0x55; 63]);
    let ca = [string(b"ssh-rsa"), string(&[1, 0, 1]), string(&modulus)].concat();
    let signature = [string(b"rsa-sha2-256"), string(&[9; 64])].concat();
    let raw = good().to_bytes().unwrap();
    // The certificate ends with the authority's key (51 bytes for Ed25519) and its signature (83), each with a length.
    let body = &raw[..raw.len() - (4 + 51) - (4 + 83)];
    let c = Certificate::from_bytes(&[body, &string(&ca), &string(&signature)].concat()).unwrap();
    let known = format!(
        "@cert-authority {HOST} ssh-rsa {}\n",
        data_encoding::BASE64.encode(&ca)
    );
    match check(&known, &c) {
        HostCertCheck::Bad(why @ BadCertificate::CannotCheck(_)) => {
            assert!(
                why.to_string().contains("can't check its certificate"),
                "{why}"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// `@revoked` counts for an authority that no `@cert-authority` line names, too.
#[test]
fn a_revoked_authority_nobody_named_is_refused() {
    let c = cert_by(3, |b| {
        b.valid_principal(HOST).unwrap();
    });
    let known = format!("{}@revoked * {}\n", authority(), line(key(3).public_key()));
    assert!(matches!(check(&known, &c), HostCertCheck::Revoked(_)));
}
