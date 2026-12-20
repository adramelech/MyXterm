//! What a finished pipe write means for the bridge (crates/mcp `Connector`, review 3b-3 recheck): **an error from the
//! writer must mean the frame's last byte did not reach the pipe**, because the bridge answers a `run_command` whose
//! write failed with `ran: no`.
//!
//! A named-pipe write completes successfully once its last byte is in the pipe (buffered, or read by the other end); a
//! write that is cancelled (deadline, shutdown) or broken completes with an error and the count of bytes that did go
//! in. So the verdict follows the count, not the status: a failure that still counts every byte is treated as
//! delivered, and the writer then closes the connection, so the call is answered "outcome unknown" (`ran: unknown`)
//! instead of `ran: no`. Windows is not known to report that combination; the rule makes the contract hold even if it
//! does.

/// The verdict on one finished write request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteVerdict {
    /// This many bytes went into the pipe; the caller's `write_all` goes on with the rest.
    Wrote(usize),
    /// The last byte of the request did not go in: report an error.
    NotDelivered,
    /// The OS reported an error but counted every byte: report success for all of them and close the connection.
    DeliveredThenFailed,
}

/// `requested`: bytes in the request; `transferred`: bytes the OS says went in; `ok`: whether it reported success.
pub fn judge(requested: usize, transferred: usize, ok: bool) -> WriteVerdict {
    if requested > 0 && transferred >= requested {
        return if ok {
            WriteVerdict::Wrote(requested)
        } else {
            WriteVerdict::DeliveredThenFailed
        };
    }
    if ok && transferred > 0 {
        WriteVerdict::Wrote(transferred)
    } else {
        WriteVerdict::NotDelivered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_reported_only_when_the_last_byte_did_not_go_in() {
        assert_eq!(judge(100, 100, true), WriteVerdict::Wrote(100));
        assert_eq!(judge(100, 40, true), WriteVerdict::Wrote(40));
        // Cancelled or broken part-way, or before anything went in.
        assert_eq!(judge(100, 99, false), WriteVerdict::NotDelivered);
        assert_eq!(judge(100, 0, false), WriteVerdict::NotDelivered);
        // A "success" that moved nothing is not a delivery either.
        assert_eq!(judge(100, 0, true), WriteVerdict::NotDelivered);
        // Every byte counted although the status is an error: never `ran: no`.
        assert_eq!(judge(100, 100, false), WriteVerdict::DeliveredThenFailed);
        assert_eq!(judge(100, 150, false), WriteVerdict::DeliveredThenFailed);
        assert_eq!(judge(100, 150, true), WriteVerdict::Wrote(100));
    }
}
