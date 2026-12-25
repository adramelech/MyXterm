//! What a remote pane's identity strip says about the host it reached (TAB_LOOK_R1 §2). The usual case, the built-in SSH
//! on a host whose key was already known, says nothing: `user@host` stands alone. So silence means "verified" and must
//! never appear for anything else: every other state has a word that is its own part of the strip and never gives way
//! ([`crate::strip_fit::Parts::trust`]), and a longer explanation after it that does.

use myxterm_l10n::tr;

/// The connection behind a pane, as far as its strip is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// The built-in SSH; `known`: whether the host's key was in known_hosts before this connect, `None` until it is up.
    BuiltIn {
        known: Option<bool>,
    },
    /// The built-in SSH, up; only the host's certificate speaks for it and there is a reason to keep stored secrets back
    /// (`HopSummary::certificate_hold`).
    CertificateHold,
    SystemSsh,
    Mosh,
    /// A local shell, Telnet or a serial port: their plates say what they are.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trust {
    /// The only silent state of a live SSH pane.
    Verified,
    Connecting,
    /// The user accepted this key (new, or in place of a changed one) at this connect.
    NewKey,
    /// Trusted through its certificate, against or without what known_hosts records for the host itself.
    CertificateOnly,
    /// Another program holds the connection; MyXterm repeats what it was asked for.
    SystemSsh,
    Mosh,
    /// Over: the EXITED / DISCONNECTED plate says it.
    Ended,
    /// Not SSH.
    Unsaid,
}

impl Trust {
    pub(crate) fn of(link: Link, exited: bool) -> Trust {
        match link {
            Link::Other => Trust::Unsaid,
            _ if exited => Trust::Ended,
            Link::BuiltIn { known: Some(true) } => Trust::Verified,
            Link::BuiltIn { known: Some(false) } => Trust::NewKey,
            Link::BuiltIn { known: None } => Trust::Connecting,
            Link::CertificateHold => Trust::CertificateOnly,
            Link::SystemSsh => Trust::SystemSsh,
            Link::Mosh => Trust::Mosh,
        }
    }

    /// The word that never gives way; empty where the strip says nothing.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Trust::Connecting => tr!(safety, ctx = "identity strip", "connecting"),
            Trust::NewKey => tr!(safety, ctx = "identity strip", "new host key"),
            Trust::CertificateOnly => tr!(safety, ctx = "identity strip", "certificate only"),
            Trust::SystemSsh | Trust::Mosh => tr!(
                safety,
                ctx = "identity strip: another program made this connection, MyXterm repeats what it was told",
                "reported"
            ),
            Trust::Verified | Trust::Ended | Trust::Unsaid => "",
        }
    }

    /// The explanation after the word; cut first when the pane is narrow.
    pub(crate) fn detail(self) -> &'static str {
        match self {
            // True for as long as the strip shows it, so no "now" (TAB_LOOK_R1 S5).
            Trust::NewKey => tr!(
                safety,
                ctx = "identity strip: the new host key was",
                "accepted by you at this connect"
            ),
            Trust::CertificateOnly => tr!(
                safety,
                ctx = "identity strip: only the host's certificate vouches for it",
                "stored passwords and codes are not sent"
            ),
            Trust::SystemSsh => tr!(safety, ctx = "identity strip", "system OpenSSH"),
            Trust::Mosh => tr!(safety, ctx = "identity strip", "mosh over SSH + UDP"),
            _ => "",
        }
    }

    /// The whole of it, for the tooltip and "Show who and where": here the verified state is said in words too.
    pub(crate) fn sentence(self) -> String {
        match self {
            Trust::Verified => tr!(
                safety,
                ctx = "tooltip of the identity strip: the key was in known_hosts",
                "host key verified"
            )
            .to_string(),
            _ if self.detail().is_empty() => self.word().to_string(),
            _ => format!("{} \u{b7} {}", self.word(), self.detail()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TAB_LOOK_R1 M1: silence means "verified" and nothing else. An ended pane has its plate instead, which outlasts
    /// everything but the host (`strip_fit`).
    #[test]
    fn only_a_live_pane_with_a_known_key_says_nothing() {
        let links = [
            Link::BuiltIn { known: None },
            Link::BuiltIn { known: Some(true) },
            Link::BuiltIn { known: Some(false) },
            Link::CertificateHold,
            Link::SystemSsh,
            Link::Mosh,
        ];
        for link in links {
            for exited in [false, true] {
                let t = Trust::of(link, exited);
                assert_eq!(
                    t.word().is_empty(),
                    t == Trust::Verified || t == Trust::Ended,
                    "{link:?} exited {exited}"
                );
                assert_eq!(t == Trust::Ended, exited, "{link:?}");
                assert_eq!(
                    t == Trust::Verified,
                    !exited && link == Link::BuiltIn { known: Some(true) }
                );
                if t.word().is_empty() {
                    assert_eq!(t.detail(), "", "no engine words: {link:?}");
                }
            }
        }
        assert_eq!(Trust::of(Link::Other, false), Trust::Unsaid);
    }

    /// TAB_LOOK_R1 S5: the strip stands for hours, so nothing on it says "now"; "verified" is in the tooltip only.
    #[test]
    fn the_words_stay_true_after_an_hour() {
        let said = |t: Trust| format!("{} {}", t.word(), t.detail());
        assert_eq!(
            said(Trust::NewKey),
            "new host key accepted by you at this connect"
        );
        for t in [
            Trust::Verified,
            Trust::Connecting,
            Trust::NewKey,
            Trust::CertificateOnly,
            Trust::SystemSsh,
            Trust::Mosh,
        ] {
            let s = said(t);
            assert!(!s.contains("now") && !s.contains("verified"), "{s}");
        }
        assert!(Trust::Verified.sentence().contains("verified"));
        assert_eq!(Trust::Ended.sentence(), "");
    }
}
