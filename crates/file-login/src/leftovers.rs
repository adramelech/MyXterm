//! Parts of uploads that never became a file: invisible in every listing, and paid for. The engine tells of them and
//! clears them up by itself later; this is the list the user sees meanwhile, and can act on.

use myxterm_files::{UnfinishedUpload, UploadState};

/// Most rows kept. The oldest go first: the engine still clears them up, or did what it could.
const MAX: usize = 100;

/// One upload whose parts are, or may be, on the server. Its ID means nothing to the user and isn't for showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    pub upload: UnfinishedUpload,
    /// Why it couldn't be removed, after a try.
    pub failed: Option<String>,
    /// The user asked for it to be removed, and there is no answer yet.
    pub removing: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Leftovers(Vec<Leftover>);

impl Leftovers {
    /// Oldest first.
    pub fn all(&self) -> &[Leftover] {
        &self.0
    }

    /// What the engine said. `true`: the parts are gone now because they were removed, by it or for the user.
    pub fn told(&mut self, upload: UnfinishedUpload, state: UploadState) -> bool {
        let at = self.0.iter().position(|l| l.upload == upload);
        let failed = match state {
            UploadState::Removed | UploadState::Gone => {
                self.0.retain(|l| l.upload != upload);
                return state == UploadState::Removed;
            }
            UploadState::Kept => None,
            UploadState::Failed(why) => Some(why),
        };
        let row = Leftover {
            upload,
            failed,
            removing: false,
        };
        match at {
            Some(i) => self.0[i] = row,
            None => {
                if self.0.len() >= MAX {
                    self.0.remove(0);
                }
                self.0.push(row);
            }
        }
        false
    }

    /// "Remove" on the row of `upload_id`: what to ask the engine for, once.
    pub fn remove(&mut self, upload_id: &str) -> Option<UnfinishedUpload> {
        let l = (self.0.iter_mut()).find(|l| l.upload.upload_id == upload_id && !l.removing)?;
        l.removing = true;
        Some(l.upload.clone())
    }

    /// The connection ended: no answer comes any more.
    pub fn connection_over(&mut self) {
        for l in &mut self.0 {
            l.removing = false;
        }
    }

    /// Another server: these are not on it.
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(id: &str) -> UnfinishedUpload {
        UnfinishedUpload {
            path: "/bucket/a".into(),
            upload_id: id.into(),
        }
    }

    #[test]
    fn a_row_stays_until_the_server_has_nothing_left() {
        let mut l = Leftovers::default();
        assert!(!l.told(up("1"), UploadState::Kept));
        l.told(up("2"), UploadState::Kept);
        assert_eq!(l.remove("1"), Some(up("1")));
        assert_eq!(l.remove("1"), None, "asked for once");
        assert_eq!(l.remove("none"), None);
        // It didn't work: said on the same row, and it can be tried again.
        assert!(!l.told(up("1"), UploadState::Failed("no".into())));
        assert_eq!(l.all().len(), 2);
        assert_eq!(l.all()[0].failed.as_deref(), Some("no"));
        assert!(l.remove("1").is_some());
        l.connection_over();
        assert!(l.remove("1").is_some(), "after a reconnect");
        assert!(l.told(up("1"), UploadState::Removed));
        assert!(!l.told(up("2"), UploadState::Gone));
        assert!(l.all().is_empty());
        for i in 0..MAX + 5 {
            l.told(up(&i.to_string()), UploadState::Kept);
        }
        assert_eq!(l.all().len(), MAX);
        assert_eq!(l.all()[0].upload.upload_id, "5");
    }
}
