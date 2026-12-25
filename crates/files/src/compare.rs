//! Compares the two folders a file window shows, by name, size and date (SFTP-103). It only reads the two lists.
//! What differs is marked; copying is a step of its own, with all its questions.

use std::collections::{BTreeSet, HashMap};

use crate::FileEntry;

/// Dates this many seconds apart count as the same: FAT keeps even seconds only.
const SAME_SECONDS: u32 = 2;

/// What [`compare`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compared {
    /// Names the other side lacks, or has older.
    pub left: BTreeSet<String>,
    pub right: BTreeSet<String>,
    /// Files with a different size where the newer one isn't known; in `left` and `right`.
    pub unknown: usize,
    /// Files that are the same on both sides.
    pub same: usize,
    /// Folders and links on both sides: what is in them wasn't compared.
    pub not_looked_into: usize,
    /// A file on one side, a folder on the other; in neither list.
    pub clash: usize,
}

/// `dates`: whether both sides keep a file's own date (a store that sets the time of the upload doesn't).
pub fn compare(left: &[FileEntry], right: &[FileEntry], dates: bool) -> Compared {
    let mut there: HashMap<&str, &FileEntry> = right.iter().map(|e| (&*e.name, e)).collect();
    let mut out = Compared::default();
    for l in left {
        let Some(r) = there.remove(&*l.name) else {
            out.left.insert(l.name.clone());
            continue;
        };
        if l.is_symlink || r.is_symlink || (l.is_dir && r.is_dir) {
            out.not_looked_into += 1;
            continue;
        }
        if l.is_dir != r.is_dir {
            out.clash += 1;
            continue;
        }
        let newer = match (l.mtime, r.mtime) {
            (Some(a), Some(b)) if dates && a.abs_diff(b) > SAME_SECONDS => Some(a > b),
            _ => None,
        };
        match newer {
            Some(true) => out.left.insert(l.name.clone()),
            Some(false) => out.right.insert(l.name.clone()),
            None if l.size == r.size => {
                out.same += 1;
                continue;
            }
            None => {
                out.unknown += 1;
                out.left.insert(l.name.clone());
                out.right.insert(l.name.clone())
            }
        };
    }
    out.right.extend(there.into_keys().map(String::from));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64, mtime: u32) -> FileEntry {
        FileEntry {
            name: name.into(),
            is_dir: false,
            is_symlink: false,
            size,
            mtime: Some(mtime),
            permissions: None,
        }
    }

    fn dir(name: &str) -> FileEntry {
        FileEntry {
            is_dir: true,
            ..file(name, 0, 1)
        }
    }

    fn names(set: &BTreeSet<String>) -> Vec<&str> {
        set.iter().map(|s| &**s).collect()
    }

    #[test]
    fn missing_and_newer_files_are_named_on_their_side() {
        let left = [
            file("both", 5, 100),
            file("fat", 5, 100),
            file("newer here", 5, 200),
            file("newer there", 9, 100),
            file("only here", 1, 1),
            dir("folder here"),
        ];
        let right = [
            file("both", 5, 100),
            file("fat", 5, 102),
            file("newer here", 5, 100),
            file("newer there", 5, 200),
            file("Only here", 1, 1),
        ];
        let c = compare(&left, &right, true);
        assert_eq!(names(&c.left), ["folder here", "newer here", "only here"]);
        assert_eq!(names(&c.right), ["Only here", "newer there"], "case counts");
        assert_eq!((c.same, c.unknown, c.clash), (2, 0, 0));
    }

    #[test]
    fn without_dates_only_the_size_counts_and_no_side_is_called_newer() {
        let left = [file("a", 5, 100), file("b", 5, 100)];
        let right = [file("a", 5, 900), file("b", 6, 900)];
        let c = compare(&left, &right, false);
        assert_eq!((names(&c.left), names(&c.right)), (vec!["b"], vec!["b"]));
        assert_eq!((c.same, c.unknown), (1, 1));
        // The same for one file whose date the server left out.
        let mut bare = file("b", 6, 0);
        bare.mtime = None;
        assert_eq!(compare(&left[1..], &[bare], true).unknown, 1);
    }

    #[test]
    fn folders_links_and_clashes_are_counted_and_never_named() {
        let link = FileEntry {
            is_symlink: true,
            ..file("link", 3, 1)
        };
        let left = [dir("d"), link, file("x", 1, 1)];
        let right = [dir("d"), file("link", 900, 9), dir("x")];
        let c = compare(&left, &right, true);
        assert!(c.left.is_empty() && c.right.is_empty(), "{c:?}");
        assert_eq!((c.not_looked_into, c.clash), (2, 1));
    }
}
