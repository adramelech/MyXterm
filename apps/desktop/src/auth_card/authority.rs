//! The host-key question for a host that known_hosts puts under a certificate authority (`@cert-authority`), when the
//! server didn't prove itself with a good certificate of it (SSH-006, docs/user/HOST_KEYS.md). It asks about the plain
//! key as for a new host, with what is wrong said first, and with less to press by accident: Enter is never "Trust and
//! save"; a key that came in a failed certificate of the named authority can only be trusted once; and where the
//! fingerprint is typed to replace a key (PROD, "Always type the fingerprint"), its end is typed here too.

use super::replace::end_of;
use super::*;
use myxterm_ssh::{AuthorityGap, CertProblem, Prompt};

/// The gap of a covered host's question; `None` for every other card.
pub(super) fn gap(ask: &Ask) -> Option<&AuthorityGap> {
    match ask {
        Ask::Ssh(p) => match &p.kind {
            PromptKind::HostKey { authority, .. } => authority.as_deref(),
            _ => None,
        },
        _ => None,
    }
}

/// What is wrong, as a whole sentence. The certificate's own words (names, algorithm) are already safe to show.
pub(super) fn problem_text(p: &CertProblem) -> String {
    let when = |at: u64| myxterm_ssh::utc_minute(at).unwrap_or_else(|| "?".into());
    match p {
        CertProblem::NotPresented => tr!(safety, "The server didn't present a certificate.").into(),
        CertProblem::AuthorityUnreadable => tr!(
            safety,
            "MyXterm can't read the authority's key in that line, so no certificate can be checked."
        )
        .into(),
        CertProblem::OtherAuthority { fingerprint } => tr!(
            safety,
            "The server's certificate is signed by another authority ({fingerprint}).",
            fingerprint = fingerprint
        ),
        CertProblem::SignatureAlgorithm { algorithm } => tr!(
            safety,
            "The server's certificate is signed with {algorithm}, which is not accepted any more.",
            algorithm = algorithm
        ),
        CertProblem::NotAHostCertificate => tr!(
            safety,
            "The server's certificate is one for signing in as a user, not for a host."
        )
        .into(),
        CertProblem::NotYetValid { from } => tr!(
            safety,
            "By this computer's clock the server's certificate is valid only from {date}.",
            date = when(*from)
        ),
        CertProblem::Expired { on } => tr!(
            safety,
            "By this computer's clock the server's certificate expired on {date}.",
            date = when(*on)
        ),
        CertProblem::CriticalOption { name } => tr!(
            safety,
            "The server's certificate has a condition MyXterm doesn't know: {name}.",
            name = name
        ),
        CertProblem::NoPrincipals => tr!(safety, "The server's certificate names no host.").into(),
        CertProblem::OtherName { names } => tr!(
            safety,
            "The server's certificate is for another host: {names}.",
            names = names
        ),
    }
}

impl AuthPane {
    /// The end of the fingerprint is typed before the visible card trusts anything.
    fn types_end(&self, cx: &App) -> bool {
        let Some(Active { card, .. }) = &self.active else {
            return false;
        };
        let Ask::Ssh(p) = &card.ask else { return false };
        gap(&card.ask).is_some()
            && (self.prod
                || crate::host_key_rule::HostKeyRule::of(cx).types(&p.hop.host, p.hop.port))
    }

    /// A trust button of the host-key card: answers, unless the fingerprint's end is asked for and isn't there.
    pub(super) fn trust(&mut self, reply: Reply, window: &mut Window, cx: &mut Context<Self>) {
        let types = self.types_end(cx);
        let Some(a) = &mut self.active else { return };
        let typed = match (&a.card.ask, a.fields.first()) {
            (Ask::Ssh(p), Some(Field::Plain(f))) => {
                f.read(cx).text() == end_of(&p.host_key.fingerprint())
            }
            _ => false,
        };
        if types && !typed {
            if a.fields.is_empty() {
                // The host became PROD while the card was open.
                a.fields.push(end_field(cx));
            }
            a.mistyped = true;
            return cx.notify();
        }
        self.finish(reply, Some(window), cx);
    }

    /// The field a new card starts with, if the end of the fingerprint is asked for.
    pub(super) fn authority_field(&self, card: &Card, cx: &mut Context<Self>) -> Option<Field> {
        let Ask::Ssh(p) = &card.ask else { return None };
        (gap(&card.ask).is_some()
            && (self.prod
                || crate::host_key_rule::HostKeyRule::of(cx).types(&p.hop.host, p.hop.port)))
        .then(|| end_field(cx))
    }

    pub(super) fn authority_parts(
        &self,
        p: &Prompt,
        gap: &AuthorityGap,
        field: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> CardParts {
        let prod = self.prod;
        let second = |text: String| div().text_color(c(color::TEXT_SECONDARY)).child(text);
        let fingerprint = p.host_key.fingerprint();
        let mistyped = self.active.as_ref().is_some_and(|a| a.mistyped);
        let mut parts = CardParts::new(header(
            "server",
            tr!(safety, "Host not proven by a certificate").into(),
            Some(&p.hop),
            prod,
        ))
        .body(note_line(&problem_text(&gap.problem)).debug_selector(|| "hk-problem".into()))
        .body(second(tr!(
            safety,
            "known_hosts says that {host}:{port} proves itself with a certificate ({line}).",
            host = p.hop.host,
            port = p.hop.port,
            line = gap.line
        )))
        .body(second(if gap.may_save() {
            tr!(
                safety,
                "It may be a host that never got a certificate from this authority, or somebody between you and it. Compare the fingerprint with one from the host's owner before trusting it."
            )
            .into()
        } else {
            tr!(
                safety,
                "The key below came with that certificate and may belong to another host. The cure is a new certificate from the host's owner, so this key can't be saved; trust it once only if they confirm the fingerprint."
            )
            .into()
        }))
        .body(kv(
            30,
            tr!(ctx = "host key card", "Key type"),
            p.host_key.algorithm(),
            color::TEXT,
        ))
        .body(kv(
            31,
            tr!(ctx = "host key card", "Fingerprint"),
            fingerprint.clone(),
            color::TEXT,
        ));
        if let Some(f) = field {
            let end = end_of(&fingerprint);
            parts = parts
                .body(second(tr!(
                    safety,
                    "To trust it, type the end of the fingerprint: {end}",
                    end = end
                )))
                .field(Some(
                    div()
                        .child(f)
                        .debug_selector(|| "hk-end".into())
                        .into_any_element(),
                ))
                .body_some(mistyped.then(|| {
                    note_line(tr!(
                        safety,
                        "Nothing was trusted: the characters don't match the end of the fingerprint."
                    ))
                    .debug_selector(|| "hk-mistyped".into())
                }));
        }
        parts.footer(self.buttons(cx)).footer(hint(if gap.may_save() {
            tr!(
                safety,
                "No default: click a button, or Tab to one and press Enter. Trust and save records this key, and this host then needs no certificate · Esc: cancel"
            )
            .into()
        } else {
            tr!(
                safety,
                "No default: click a button, or Tab to one and press Enter. Trust once is for this connection only · Esc: cancel"
            )
            .into()
        }))
    }
}

fn end_field(cx: &mut Context<AuthPane>) -> Field {
    Field::Plain(cx.new(|cx| {
        TextInput::new(tr!("type the characters shown"), "", cx)
            .mono()
            .max_len(16)
    }))
}
