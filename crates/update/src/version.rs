//! SemVer versions and their order. Precedence ignores build metadata (`1.2.0+abc` == `1.2.0`), so a rebuild is never
//! "newer"; a pre-release sorts before its release (`1.3.0-rc.1` < `1.3.0`). Nothing is ever offered unless it is
//! strictly newer than the installed version: there are no downgrades through the update channel.

use std::cmp::Ordering;

pub use semver::Version;

/// Parses a strict SemVer version (no leading `v`, no spaces, at most 64 characters).
pub fn parse(s: &str) -> Result<Version, String> {
    if s.len() > 64 {
        return Err("version is longer than 64 characters".into());
    }
    Version::parse(s).map_err(|e| format!("not a SemVer version ({e})"))
}

/// `offered` compared with `installed` by SemVer precedence.
pub fn compare(installed: &Version, offered: &Version) -> Ordering {
    offered.cmp_precedence(installed)
}

/// Whether `offered` is strictly newer than `installed`.
pub fn is_newer(installed: &Version, offered: &Version) -> bool {
    compare(installed, offered) == Ordering::Greater
}

/// Whether `v` is a pre-release (`1.3.0-rc.1`).
pub fn is_prerelease(v: &Version) -> bool {
    !v.pre.is_empty()
}

/// A build that is not a release and names no release it follows: version `0.0.0`, with any pre-release or build
/// part. The per-commit builds of `main` (`0.0.0-dev+<commit>`, release-build.yml, published as `preview-<commit>`)
/// are such builds. By SemVer every release is "newer" than `0.0.0-dev`, but such a build usually holds changes made
/// after the newest release, so offering that release would update it backwards (BUG-065). Nothing is offered to it;
/// the newest release is only named.
pub fn is_unversioned(v: &Version) -> bool {
    v.major == 0 && v.minor == 0 && v.patch == 0
}

/// Whether `offered` is an update for `installed`: strictly newer, and `installed` is a real version
/// ([`is_unversioned`] builds get no offers).
pub fn is_update(installed: &Version, offered: &Version) -> bool {
    !is_unversioned(installed) && is_newer(installed, offered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        parse(s).expect(s)
    }

    #[test]
    fn newer_means_strictly_greater_precedence() {
        assert!(is_newer(&v("1.2.4"), &v("1.3.0")));
        assert!(is_newer(&v("1.3.0-rc.1"), &v("1.3.0")));
        assert!(is_newer(&v("0.9.9"), &v("1.0.0-alpha.1")));
        assert!(!is_newer(&v("1.3.0"), &v("1.3.0")));
        assert!(
            !is_newer(&v("1.3.0"), &v("1.3.0+rebuild.2")),
            "build metadata is no newer"
        );
        assert!(!is_newer(&v("1.3.0"), &v("1.2.9")), "downgrade");
        assert!(
            !is_newer(&v("1.3.0"), &v("1.3.0-rc.9")),
            "the pre-release of an installed release"
        );
        assert!(is_prerelease(&v("1.3.0-rc.1")) && !is_prerelease(&v("1.3.0")));
    }

    /// The first stable release, 0.1.0, follows its release candidates: every 0.1.0-rc.N is offered 0.1.0, and 0.1.0
    /// is never offered one of its own release candidates (only a later version, such as 0.1.1-rc.1 or 0.2.0).
    #[test]
    fn the_first_stable_release_is_newer_than_its_release_candidates() {
        for rc in [
            "0.1.0-rc.1",
            "0.1.0-rc.5",
            "0.1.0-rc.10",
            "0.1.0-rc.5+rebuild",
        ] {
            assert!(is_update(&v(rc), &v("0.1.0")), "{rc} -> 0.1.0");
            assert!(!is_update(&v("0.1.0"), &v(rc)), "0.1.0 -> {rc}");
        }
        assert!(!is_prerelease(&v("0.1.0")));
        assert!(is_update(&v("0.1.0"), &v("0.1.1-rc.1")));
        assert!(is_update(&v("0.1.0"), &v("0.2.0")));
        assert!(!is_update(&v("0.1.0"), &v("0.1.0+rebuild")));
    }

    /// BUG-065: the per-commit preview builds (`0.0.0-dev+<commit>`) are never offered a release, which would often
    /// be older than the build; release candidates and releases still are.
    #[test]
    fn per_commit_builds_are_never_offered_a_release() {
        for dev in ["0.0.0-dev+ef426f8", "0.0.0-dev", "0.0.0", "0.0.0+abc"] {
            assert!(is_unversioned(&v(dev)), "{dev}");
            for rel in ["0.1.0-rc.5", "0.1.0", "1.0.0", "0.0.1"] {
                assert!(
                    is_newer(&v(dev), &v(rel)),
                    "SemVer alone says {rel} > {dev}"
                );
                assert!(
                    !is_update(&v(dev), &v(rel)),
                    "{dev} must not be offered {rel}"
                );
            }
        }
        for real in ["0.1.0-rc.4", "0.0.1", "0.1.0-rc.5+rebuild"] {
            assert!(!is_unversioned(&v(real)), "{real}");
        }
        assert!(is_update(&v("0.1.0-rc.4"), &v("0.1.0-rc.5")));
        assert!(!is_update(&v("0.1.0-rc.5"), &v("0.1.0-rc.5")));
        assert!(!is_update(&v("0.1.0-rc.5+3.ef426f8"), &v("0.1.0-rc.5")));
    }

    #[test]
    fn parsing_is_strict() {
        for bad in ["v1.2.3", "1.2", " 1.2.3", "1.2.3 ", "01.2.3", ""] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(parse(&format!("1.2.3-{}", "a".repeat(80))).is_err());
        assert_eq!(v("0.0.0-dev+abc1234").pre.as_str(), "dev");
    }
}
