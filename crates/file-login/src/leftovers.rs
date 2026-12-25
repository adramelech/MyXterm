//! Parts of uploads that never became a file: invisible in every listing, and paid for. The engine tells of them; this
//! is the list the user sees, and can act on. A row outlives its connection: whoever drops the list must say so first
//! ([`Leftovers::names`]).

use myxterm_files::{UnfinishedUpload, UploadState};

/// Most rows kept. The oldest go first, and are counted.
const MAX: usize = 100;

/// One upload whose parts are, or may be, on the server. Its ID means nothing to the user and isn't for showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub upload: UnfinishedUpload,
    /// The address of the server they are on: a connection to another one can do nothing about them.
    pub server: String,
    /// Why it couldn't be removed, after a try.
    pub failed: Option<String>,
    /// It was asked for that they are removed, and there is no answer yet.
    pub removing: bool,
    /// The engine of the connection that is open looks at them again by itself.
    pub by_itself: bool,
}

impl Leftover {
    /// The file that didn't appear, without its folder.
    pub fn name(&self) -> &str {
        let p = &self.upload.path;
        p.rsplit_once('/').map_or(p, |(_, n)| n)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Leftovers {
    rows: Vec<Leftover>,
    dropped: usize,
}

impl Leftovers {
    /// Oldest first.
    pub fn all(&self) -> &[Leftover] {
        &self.rows
    }

    /// How many more there were than rows are kept.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// What an engine said of an upload on `server`; `now`: it is the engine of the connection that is open. `true`: the
    /// parts are gone now because they were removed, by it or for the user.
    pub fn told(
        &mut self,
        upload: UnfinishedUpload,
        state: UploadState,
        server: &str,
        now: bool,
    ) -> bool {
        let same = |l: &Leftover| l.upload == upload && l.server == server;
        let at = self.rows.iter().position(same);
        let failed = match state {
            UploadState::Removed | UploadState::Gone => {
                if let Some(i) = at {
                    self.rows.remove(i);
                }
                return state == UploadState::Removed;
            }
            UploadState::Kept => None,
            UploadState::Failed(why) => Some(why),
        };
        let row = Leftover {
            by_itself: now && failed.is_none(),
            upload,
            server: server.into(),
            failed,
            removing: false,
        };
        match at {
            // An earlier connection's last word, and the one that is open is at it already.
            Some(i) if !now && self.rows[i].removing => {}
            Some(i) => self.rows[i] = row,
            None => {
                if self.rows.len() >= MAX {
                    self.rows.remove(0);
                    self.dropped += 1;
                }
                self.rows.push(row);
            }
        }
        false
    }

    /// "Remove" on the row of `upload_id`, connected to `server`: what to ask the engine for, once.
    pub fn remove(&mut self, upload_id: &str, server: &str) -> Option<UnfinishedUpload> {
        let l = (self.rows.iter_mut())
            .find(|l| l.upload.upload_id == upload_id && l.server == server && !l.removing)?;
        l.removing = true;
        Some(l.upload.clone())
    }

    /// A new connection to `server` is open: what earlier ones left there, for the engine to remove. The last one gave up
    /// what it had left when it ended, so nothing is still being put together.
    pub fn adopt(&mut self, server: &str) -> Vec<UnfinishedUpload> {
        (self.rows.iter_mut())
            .filter(|l| l.server == server && !l.by_itself && !l.removing)
            .map(|l| {
                l.removing = true;
                l.upload.clone()
            })
            .collect()
    }

    /// The connection ended: no answer comes any more, and nothing happens by itself.
    pub fn connection_over(&mut self) {
        for l in &mut self.rows {
            l.removing = false;
            l.by_itself = false;
        }
    }

    /// The files, for the question before the list is dropped, and how many there are.
    pub fn names(&self, most: usize) -> (Vec<String>, usize) {
        let names = self.rows.iter().take(most).map(|l| l.name().to_string());
        (names.collect(), self.rows.len() + self.dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(id: &str) -> UnfinishedUpload {
        UnfinishedUpload {
            path: "/bucket/dir/a".into(),
            upload_id: id.into(),
        }
    }

    #[test]
    fn a_row_stays_until_the_server_has_nothing_left() {
        let mut l = Leftovers::default();
        assert!(!l.told(up("1"), UploadState::Kept, "s", true));
        l.told(up("2"), UploadState::Kept, "s", true);
        assert!(l.all().iter().all(|r| r.by_itself && r.name() == "a"));
        assert_eq!(l.remove("1", "s"), Some(up("1")));
        assert_eq!(l.remove("1", "s"), None, "asked for once");
        assert_eq!(l.remove("none", "s"), None);
        // It didn't work: said on the same row, and it can be tried again.
        assert!(!l.told(up("1"), UploadState::Failed("no".into()), "s", true));
        assert_eq!(l.all().len(), 2);
        assert_eq!(l.all()[0].failed.as_deref(), Some("no"));
        assert!(!l.all()[0].by_itself);
        assert!(l.remove("1", "s").is_some());
        l.connection_over();
        assert!(l.remove("1", "s").is_some(), "after a reconnect");
        assert!(l.told(up("1"), UploadState::Removed, "s", true));
        assert!(!l.told(up("2"), UploadState::Gone, "s", true));
        assert!(l.all().is_empty());
        for i in 0..MAX + 5 {
            l.told(up(&i.to_string()), UploadState::Kept, "s", true);
        }
        assert_eq!(l.all().len(), MAX);
        assert_eq!(l.all()[0].upload.upload_id, "5");
        assert_eq!((l.dropped(), l.names(2).1), (5, MAX + 5));
    }

    /// Nothing that is over promises anything, and the next connection to the same server takes over.
    #[test]
    fn the_next_connection_takes_over() {
        let mut l = Leftovers::default();
        l.told(up("1"), UploadState::Kept, "s", true);
        l.told(up("2"), UploadState::Kept, "elsewhere", true);
        l.connection_over();
        assert!(!l.all().iter().any(|r| r.by_itself));
        // The old engine's last word comes late.
        l.told(up("3"), UploadState::Failed("no".into()), "s", false);
        assert_eq!(l.remove("2", "s"), None, "it is on another server");
        assert_eq!(l.adopt("s"), [up("1"), up("3")]);
        assert!(l.adopt("s").is_empty(), "once");
        l.told(up("1"), UploadState::Failed("no".into()), "s", false);
        assert!(l.all()[0].removing, "the new one is at it");
        l.told(up("1"), UploadState::Removed, "s", false);
        assert_eq!(l.all().len(), 2);
    }
}
