//! The built-in icons a saved session or folder can show instead of its default glyph (issue #343; review
//! FABLE_TINT_ICONS_2026-12-19 B-M2, B-M3, B-M5), and the ids of the user's own pictures ([`OwnIcon`], SESS-127). A
//! stored id is data: it is matched against this list, or read as the number of a picture in MyXterm's own `icons`
//! folder, and nothing else. It is never a path, so a value this build doesn't know (a newer MyXterm's icon, a hand
//! edit, `../x`) draws the default glyph and is kept as written.
//!
//! Sessions get stroked device glyphs; folders get filled place glyphs (ENV_COLOUR_R1 §7.2: filled = folder,
//! stroked = session). The two lists are separate even where a word repeats (`cloud`).

/// Longest icon id this build writes, in bytes (ASCII lower-case letters, digits and `-`).
pub const MAX_ID: usize = 32;

/// A well-formed id: what [`crate::Op::SetIcon`] accepts. Reading never refuses one that isn't (it is kept).
pub fn well_formed(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

macro_rules! icon_set {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $id:literal),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),*
        }

        impl $name {
            /// Every icon, in picker order.
            pub const ALL: &'static [$name] = &[$($name::$variant),*];

            /// The id written to the sessions file.
            pub const fn id(self) -> &'static str {
                match self {
                    $($name::$variant => $id),*
                }
            }

            /// The icon with this exact id; `None` for anything else.
            pub fn parse(id: &str) -> Option<$name> {
                match id {
                    $($id => Some($name::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

icon_set!(
    /// A session's device glyph (14, cut to what survives 16 px: B-M5).
    SessionIcon {
        Router = "router",
        Switch = "switch",
        Firewall = "firewall",
        LoadBalancer = "load-balancer",
        Server = "server",
        Hypervisor = "hypervisor",
        Container = "container",
        Database = "database",
        Storage = "storage",
        Cloud = "cloud",
        AccessPoint = "access-point",
        ConsoleServer = "console-server",
        OutOfBand = "out-of-band",
        Power = "power",
    }
);

icon_set!(
    /// A folder's place glyph (B-M2); the default is the plain folder.
    FolderIcon {
        Site = "site",
        Rack = "rack",
        Cloud = "cloud",
        Globe = "globe",
        Home = "home",
        Shield = "shield",
        Pin = "pin",
    }
);

/// A picture the user added (SESS-127), by a number made from its content: the same picture always has the same id,
/// so a sessions file copied to another computer finds it again there once it is added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OwnIcon(pub u64);

impl OwnIcon {
    const PREFIX: &str = "own-";

    /// The id written to the sessions file: `own-` and 16 hex digits.
    pub fn id(self) -> String {
        format!("{}{:016x}", Self::PREFIX, self.0)
    }

    /// The icon with this exact id; `None` for anything else.
    pub fn parse(id: &str) -> Option<OwnIcon> {
        let hex = id.strip_prefix(Self::PREFIX)?;
        let icon = OwnIcon(u64::from_str_radix(hex, 16).ok()?);
        (icon.id() == id).then_some(icon)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_well_formed_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for i in SessionIcon::ALL {
            assert!(well_formed(i.id()), "{}", i.id());
            assert!(seen.insert(i.id()), "{}", i.id());
            assert_eq!(SessionIcon::parse(i.id()), Some(*i));
        }
        let mut seen = std::collections::HashSet::new();
        for i in FolderIcon::ALL {
            assert!(well_formed(i.id()), "{}", i.id());
            assert!(seen.insert(i.id()), "{}", i.id());
            assert_eq!(FolderIcon::parse(i.id()), Some(*i));
        }
        assert!(
            SessionIcon::ALL.len() <= 14,
            "B-M5: at most 14 session glyphs"
        );
    }

    #[test]
    fn an_own_icon_is_only_its_number() {
        for n in [0, 1, 0x0123_4567_89ab_cdef, u64::MAX] {
            let id = OwnIcon(n).id();
            assert!(well_formed(&id), "{id}");
            assert_eq!(OwnIcon::parse(&id), Some(OwnIcon(n)));
            assert_eq!(SessionIcon::parse(&id), None);
            assert_eq!(FolderIcon::parse(&id), None);
        }
        for odd in [
            "",
            "own-",
            "own-1",
            "own-0123456789ABCDEF",
            "own-+123456789abcdef",
            "own-0123456789abcdef0",
            "own-0123456789abcde/",
            "own-../../etc/passwd",
            "0123456789abcdef",
        ] {
            assert_eq!(OwnIcon::parse(odd), None, "{odd:?}");
        }
    }

    #[test]
    fn anything_else_is_no_icon() {
        let long = "a".repeat(10_000);
        for odd in [
            "",
            "Router",
            " router",
            "router\n",
            "../router",
            "icons/router.svg",
            "rack",
            long.as_str(),
            "\u{7}",
        ] {
            assert_eq!(SessionIcon::parse(odd), None, "{odd:?}");
        }
        assert_eq!(FolderIcon::parse("router"), None);
        assert!(!well_formed(""));
        assert!(!well_formed("Router"));
        assert!(!well_formed("a/b"));
        assert!(!well_formed(&"a".repeat(MAX_ID + 1)));
        assert!(well_formed("load-balancer"));
    }
}
