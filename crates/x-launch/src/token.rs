//! What the new process really got, and whether that is the cage.

/// Read from the suspended process by Windows' own answers. `None`: Windows did not answer, which counts as wrong.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Seen {
    pub container: Option<bool>,
    /// Without the one that Windows gives to every container a packaged app makes ([`packages_own`]).
    pub capabilities: Option<u32>,
    /// The person's own account counts for refusals only.
    pub user_deny_only: Option<bool>,
    /// The administrators group is there and counts for more than refusals.
    pub active_admin: Option<bool>,
    pub integrity: Option<u32>,
    pub privileges: Option<u32>,
    pub in_our_job: Option<bool>,
}

const LOW: u32 = 0x1000;

/// Whether `capability` is the one that stands for the app package itself, in a container that a program of this package
/// made. Windows adds it without being asked: a packaged app (the Store version) can only make containers inside its
/// package's own, `S-1-15-2-<seven numbers of the package>-<four of the container>`, and each carries
/// `S-1-15-3-<the same seven>`. It opens the package's program folder for reading, where nothing is secret. What it would
/// also open, the package's folders in the person's profile, stays closed because the person's account counts for refusals
/// only (tried in both ways on Windows 11, docs/release/X_SERVER.md).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn packages_own(capability: &str, container: &str) -> bool {
    let (Some(c), Some(all)) = (
        capability.strip_prefix("S-1-15-3-"),
        container.strip_prefix("S-1-15-2-"),
    ) else {
        return false;
    };
    let all: Vec<&str> = all.split('-').collect();
    all.len() == CHILD && c.split('-').eq(all[..PACKAGE].iter().copied())
}

/// The numbers that name a package or a container of its own in a SID, and those of a container inside a package.
const PACKAGE: usize = 7;
const CHILD: usize = PACKAGE + 4;

/// Where Windows keeps the display name of the container `sid`, below `AppContainer\Mappings` in the person's registry.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn mapping(sid: &str) -> String {
    let parts: Vec<&str> = sid.split('-').collect();
    let own = "S-1-15-2".split('-').count();
    if parts.len() == own + CHILD {
        format!("{}\\Children\\{sid}", parts[..own + PACKAGE].join("-"))
    } else {
        sid.into()
    }
}

impl Seen {
    /// The strict cage and nothing less. One privilege is allowed: every token has "bypass traverse checking".
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn is_the_cage(&self) -> bool {
        self.container == Some(true)
            && self.capabilities == Some(0)
            && self.user_deny_only == Some(true)
            && self.active_admin == Some(false)
            && self.integrity == Some(LOW)
            && self.privileges.is_some_and(|n| n <= 1)
            && self.in_our_job == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKAGED: &str = "S-1-15-2-34-13-31-70-31-36-84-17-341-167-22";

    /// The shapes are those that Windows 11 gave to a test package.
    #[test]
    fn only_the_packages_own_capability_is_no_capability() {
        assert!(packages_own("S-1-15-3-34-13-31-70-31-36-84", PACKAGED));
        for (capability, container) in [
            ("S-1-15-3-1", PACKAGED),                         // the internet
            ("S-1-15-3-34-13-31-70-31-36-85", PACKAGED),      // another package
            ("S-1-15-3-34-13-31-70-31-36", PACKAGED),         // cut short
            ("S-1-15-3-34-13-31-70-31-36-84-17", PACKAGED),   // longer
            ("S-1-15-3-1024-34-13-31-70-31-36-84", PACKAGED), // a named capability
            ("S-1-15-2-34-13-31-70-31-36-84", PACKAGED),      // no capability at all
            (
                "S-1-15-3-34-13-31-70-31-36-84",
                "S-1-15-2-34-13-31-70-31-36-84",
            ), // not packaged
            ("", ""),
        ] {
            assert!(!packages_own(capability, container), "{capability}");
        }
    }

    #[test]
    fn a_container_inside_a_package_is_looked_for_below_the_package() {
        assert_eq!(
            mapping(PACKAGED),
            format!("S-1-15-2-34-13-31-70-31-36-84\\Children\\{PACKAGED}")
        );
        let own = "S-1-15-2-34-13-31-70-31-36-84";
        assert_eq!(mapping(own), own);
    }

    #[test]
    fn every_single_difference_is_refused() {
        let right = Seen {
            container: Some(true),
            capabilities: Some(0),
            user_deny_only: Some(true),
            active_admin: Some(false),
            integrity: Some(LOW),
            privileges: Some(1),
            in_our_job: Some(true),
        };
        assert!(right.is_the_cage());
        assert!(!Seen::default().is_the_cage(), "no answer is no cage");
        for wrong in [
            Seen {
                container: Some(false),
                ..right
            },
            Seen {
                container: None,
                ..right
            },
            Seen {
                capabilities: Some(1),
                ..right
            },
            Seen {
                capabilities: None,
                ..right
            },
            Seen {
                user_deny_only: Some(false),
                ..right
            },
            Seen {
                user_deny_only: None,
                ..right
            },
            Seen {
                active_admin: Some(true),
                ..right
            },
            Seen {
                active_admin: None,
                ..right
            },
            Seen {
                integrity: Some(0x2000),
                ..right
            },
            Seen {
                integrity: Some(0),
                ..right
            },
            Seen {
                integrity: None,
                ..right
            },
            Seen {
                privileges: Some(2),
                ..right
            },
            Seen {
                privileges: None,
                ..right
            },
            Seen {
                in_our_job: Some(false),
                ..right
            },
            Seen {
                in_our_job: None,
                ..right
            },
        ] {
            assert!(!wrong.is_the_cage(), "{wrong:?}");
        }
    }
}
