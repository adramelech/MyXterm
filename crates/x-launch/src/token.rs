//! What the new process really got, and whether that is the cage.

use sha2::{Digest, Sha256};

/// Read from the suspended process by Windows' own answers. `None`: Windows did not answer, which counts as wrong.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Seen {
    pub container: Option<bool>,
    /// Without the one that Windows gives to every container a packaged app makes ([`packages_own`]).
    pub capabilities: Option<u32>,
    /// Windows takes the process for a program of an app package. Its services decide by that, not by permissions.
    pub packaged: Option<bool>,
    /// The person's own account counts for refusals only.
    pub user_deny_only: Option<bool>,
    /// The administrators group is there and counts for more than refusals.
    pub active_admin: Option<bool>,
    pub integrity: Option<u32>,
    pub privileges: Option<u32>,
    pub in_our_job: Option<bool>,
}

const LOW: u32 = 0x1000;

/// Whether the token's security attribute `name` says that the process is a program of an app package.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_package_claim(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["WIN://SYSAPPID", "WIN://PKG"]
        .iter()
        .any(|c| name.starts_with(c))
}

/// Whether `capability` is the one that stands for the app package `family`, the one this MyXterm runs from, in a
/// container that it made. Windows adds it without being asked: a packaged app (the Store version) can only make containers
/// inside its package's own, `S-1-15-2-<seven numbers of the package>-<four of the container>`, and each carries
/// `S-1-15-3-<the same seven>`. By permissions it opens the package's program folder for reading, where nothing is secret.
/// What it would also open, the package's folders in the person's profile, stays closed because the person's account counts
/// for refusals only (tried on Windows 11 with files, registry and network, docs/release/X_SERVER.md).
///
/// `family`: `None` outside a package and when Windows didn't tell the name. No capability is accepted then.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn packages_own(capability: &str, container: &str, family: Option<&str>) -> bool {
    let Some(package) = family.map(numbers) else {
        return false;
    };
    let inside = container
        .strip_prefix("S-1-15-2-")
        .and_then(|c| c.strip_prefix(package.as_str()))
        .and_then(|c| c.strip_prefix('-'));
    inside.is_some_and(|c| c.split('-').count() == CHILD - PACKAGE)
        && capability.strip_prefix("S-1-15-3-") == Some(package.as_str())
}

/// The seven numbers that name the package `family` in SIDs: the start of the SHA-256 of its name in small letters.
/// Calculated here because inside a package Windows' own function answers with a container of the package instead.
fn numbers(family: &str) -> String {
    let name: Vec<u8> = family
        .to_ascii_lowercase()
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let sum = Sha256::digest(&name);
    let n: Vec<String> = sum
        .as_chunks()
        .0
        .iter()
        .take(PACKAGE)
        .map(|c| u32::from_le_bytes(*c).to_string())
        .collect();
    n.join("-")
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
            && self.packaged == Some(false)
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

    /// Names and numbers are those that Windows 11 gave to a test package and to a container of it.
    #[test]
    fn only_the_packages_own_capability_is_no_capability() {
        const FAMILY: &str = "MyXtermStoreTest.Lab_8r2pwasdrxtdy";
        const SEVEN: &str =
            "3438364574-1305963635-3185801133-708861333-3137264690-3627686087-844470433";
        assert_eq!(numbers(FAMILY), SEVEN);
        let capability = format!("S-1-15-3-{SEVEN}");
        let inside = format!("S-1-15-2-{SEVEN}-2046146429-2899307491-424376137-7");
        assert!(packages_own(&capability, &inside, Some(FAMILY)));
        assert!(!packages_own(&capability, &inside, None), "not packaged");
        assert!(!packages_own(&capability, &inside, Some("?")));
        assert!(!packages_own(
            &capability,
            &inside,
            Some("Other_8r2pwasdrxtdy")
        ));
        let whole = format!("S-1-15-2-{SEVEN}");
        assert!(
            !packages_own(&capability, &whole, Some(FAMILY)),
            "the package's own container"
        );
        assert!(!packages_own(
            &capability,
            &format!("{inside}-1"),
            Some(FAMILY)
        ));
        for other in [
            "S-1-15-3-1",                                       // the internet
            "S-1-15-3-34-13-31-70-31-36-84",                    // another package
            &capability[..capability.len() - 1],                // cut short
            &format!("{capability}-17"),                        // longer
            &capability.replace("S-1-15-3-", "S-1-15-3-1024-"), // a named capability
            &whole,                                             // no capability at all
            "",
        ] {
            assert!(!packages_own(other, &inside, Some(FAMILY)), "{other}");
        }
    }

    #[test]
    fn the_claims_of_a_package_are_known() {
        for c in [
            "WIN://SYSAPPID",
            "WIN://PKG",
            "WIN://PKGHOSTID",
            "win://pkg",
        ] {
            assert!(is_package_claim(c), "{c}");
        }
        for c in ["TSA://ProcUnique", "WIN://NOALLAPPPKG", ""] {
            assert!(!is_package_claim(c), "{c}");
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
            packaged: Some(false),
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
                packaged: Some(true),
                ..right
            },
            Seen {
                packaged: None,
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
