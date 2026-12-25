//! What can't be done with files in S3, so that it is never offered: the engine refuses the same (ADR-0017, "Refused").

/// Something the user is about to do in a folder of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// A new folder in it.
    MakeDir,
    /// `folder`: what is renamed is one.
    Rename { folder: bool },
    /// Deleting, or moving away, something in it.
    TakeAway,
    /// Copying something into it.
    Put,
}

/// Why it isn't possible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Buckets are made, renamed and deleted in the service's own console.
    Buckets,
    /// Beside the buckets there is no place for a file.
    OutsideBucket,
    /// S3 has no folder to rename, only objects whose names start alike: each would be copied and deleted, and a break
    /// would leave some under either name.
    FolderRename,
}

/// `dir`: the folder's path as the engine names it (`/`, `/bucket`, `/bucket/a/b`).
pub fn s3_refuses(act: Act, dir: &str) -> Option<Refusal> {
    let top = dir.trim_matches('/').is_empty();
    match act {
        Act::Put if top => Some(Refusal::OutsideBucket),
        Act::MakeDir | Act::Rename { .. } | Act::TakeAway if top => Some(Refusal::Buckets),
        Act::Rename { folder: true } => Some(Refusal::FolderRename),
        Act::MakeDir | Act::Rename { folder: false } | Act::TakeAway | Act::Put => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_of_buckets_only_opens_them() {
        let rename = |folder| Act::Rename { folder };
        for (act, why) in [
            (Act::MakeDir, Refusal::Buckets),
            (rename(true), Refusal::Buckets),
            (Act::TakeAway, Refusal::Buckets),
            (Act::Put, Refusal::OutsideBucket),
        ] {
            assert_eq!(s3_refuses(act, "/"), Some(why), "{act:?}");
        }
        for dir in ["/b", "/b/", "/b/c"] {
            for act in [Act::MakeDir, rename(false), Act::TakeAway, Act::Put] {
                assert_eq!(s3_refuses(act, dir), None, "{act:?} in {dir}");
            }
            assert_eq!(s3_refuses(rename(true), dir), Some(Refusal::FolderRename));
        }
    }
}
