//! What the new process really got, and whether that is the cage.

/// Read from the suspended process by Windows' own answers. `None`: Windows did not answer, which counts as wrong.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Seen {
    pub container: Option<bool>,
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
