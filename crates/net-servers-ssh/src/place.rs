//! What a signed-in client works on: one folder, and everything that counts for the whole run.

use myxterm_net_servers::share::{Incoming, Item, Open, Share};
use myxterm_net_servers::{Follow, Hub, Kind, Refusal, State, disk, share};
use std::net::IpAddr;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Open files and folders of all clients together. The program has 256 on macOS for everything it does.
pub const MAX_OPEN: usize = 64;
/// Listings of all clients together: one may take a megabyte and more.
pub const MAX_LISTS: usize = 16;

#[derive(Clone)]
pub struct Place {
    pub hub: Arc<Hub>,
    pub share: Arc<Share>,
    pub open: Arc<Semaphore>,
    pub lists: Arc<Semaphore>,
    pub ip: IpAddr,
}

/// A path as a client means it; every client begins at `/`.
pub fn names(path: &str) -> Result<Vec<String>, Refusal> {
    share::resolve(&[], path)
}

pub fn joined(names: &[String]) -> String {
    format!("/{}", names.join("/"))
}

/// What is left of a listing.
pub struct Listing {
    pub rest: std::vec::IntoIter<Item>,
    _place: OwnedSemaphorePermit,
}

/// A file on its way to the client.
pub struct Reading {
    file: Arc<Open>,
    pub item: Item,
    follow: Follow,
    _open: OwnedSemaphorePermit,
}

/// A file on its way in.
pub struct Writing {
    /// `None` only while the disk works on it, and after an error.
    file: Option<Incoming>,
    pub written: u64,
    follow: Follow,
    _open: OwnedSemaphorePermit,
}

impl Place {
    fn place(&self) -> Result<OwnedSemaphorePermit, Refusal> {
        Arc::clone(&self.open)
            .try_acquire_owned()
            .map_err(|_| Refusal::Busy)
    }

    pub async fn look(&self, names: Vec<String>) -> Result<Item, Refusal> {
        let share = Arc::clone(&self.share);
        disk(move || {
            let name = names.last().cloned().unwrap_or_else(|| "/".into());
            share.look(&names).map(|o| share.item(&o, &name))
        })
        .await?
    }

    pub async fn list(&self, names: Vec<String>) -> Result<Listing, Refusal> {
        let _place = Arc::clone(&self.lists)
            .try_acquire_owned()
            .map_err(|_| Refusal::Busy)?;
        let share = Arc::clone(&self.share);
        disk(move || {
            let folder = share.look(&names)?;
            if !folder.meta.directory {
                return Err(Refusal::NotFound);
            }
            Ok(share.list(&folder)?.0)
        })
        .await?
        .map(|all| Listing {
            rest: all.into_iter(),
            _place,
        })
    }

    pub async fn make_folder(&self, names: Vec<String>) -> Result<(), Refusal> {
        let share = Arc::clone(&self.share);
        disk(move || share.make_folder(&names)).await?
    }

    pub async fn rename(&self, from: Vec<String>, to: Vec<String>) -> Result<(), Refusal> {
        let share = Arc::clone(&self.share);
        disk(move || share.rename_own(&from, &to)).await?
    }

    /// What was refused is told, too.
    fn told<T>(&self, name: &str, upload: bool, r: Result<T, Refusal>) -> Result<T, Refusal> {
        if let Err(e) = &r {
            let (hub, why) = (&self.hub, e.clone());
            hub.refused(Kind::Ssh, self.ip, name, upload, why);
        }
        r
    }

    pub async fn read(&self, path: &str) -> Result<Reading, Refusal> {
        let r = self.open_to_read(path).await;
        self.told(path, false, r)
    }

    async fn open_to_read(&self, path: &str) -> Result<Reading, Refusal> {
        let (names, _open) = (names(path)?, self.place()?);
        let share = Arc::clone(&self.share);
        let (name, file, item) = disk(move || {
            let file = share.look(&names)?;
            if file.meta.directory {
                return Err(Refusal::Denied);
            }
            let item = share.item(&file, names.last().map_or("", String::as_str));
            Ok((joined(&names), Arc::new(file), item))
        })
        .await??;
        let mut follow = self.hub.follow(Kind::Ssh, self.ip, &name, false);
        follow.of(item.size);
        follow.begin();
        Ok(Reading {
            file,
            item,
            follow,
            _open,
        })
    }

    pub async fn write(&self, path: &str, size: Option<u64>) -> Result<Writing, Refusal> {
        let r = self.open_to_write(path, size).await;
        self.told(path, true, r)
    }

    async fn open_to_write(&self, path: &str, size: Option<u64>) -> Result<Writing, Refusal> {
        let (names, _open) = (names(path)?, self.place()?);
        let (share, name) = (Arc::clone(&self.share), joined(&names));
        let file = disk(move || Incoming::new(&share, names, size)).await??;
        let mut follow = self.hub.follow(Kind::Ssh, self.ip, &name, true);
        if let Some(s) = size {
            follow.of(s);
        }
        follow.begin();
        Ok(Writing {
            file: Some(file),
            written: 0,
            follow,
            _open,
        })
    }
}

impl Reading {
    /// Up to `most` bytes; none: the end.
    pub async fn piece(
        &mut self,
        place: &Place,
        offset: u64,
        most: usize,
    ) -> Result<Vec<u8>, Refusal> {
        let (share, file) = (Arc::clone(&place.share), Arc::clone(&self.file));
        let got = disk(move || {
            let mut buf = vec![0; most];
            share.read(&file, offset, &mut buf).map(|n| {
                buf.truncate(n);
                buf
            })
        })
        .await??;
        self.follow.at(offset + got.len() as u64);
        Ok(got)
    }

    /// The client is done with it. It may have wanted a part only.
    pub fn end(self) {
        self.follow.end(State::Done);
    }

    pub fn broken(self, why: Refusal) {
        self.follow.end(State::Failed(why));
    }
}

impl Writing {
    /// After an error nothing of the file is left.
    pub async fn piece(&mut self, offset: u64, data: Vec<u8>) -> Result<(), Refusal> {
        let mut file = self.file.take().ok_or(Refusal::Disk)?;
        let end = offset.saturating_add(data.len() as u64);
        self.file = Some(disk(move || file.write(offset, &data).map(|()| file)).await??);
        self.written = self.written.max(end);
        self.follow.at(self.written);
        Ok(())
    }

    /// All of it came: now it gets its name.
    pub async fn whole(mut self) -> Result<(), Refusal> {
        let r = match self.file.take() {
            Some(f) => disk(move || f.place()).await.and_then(|r| r),
            None => Err(Refusal::Disk),
        };
        self.follow.end(match &r {
            Ok(()) => State::Done,
            Err(e) => State::Failed(e.clone()),
        });
        r
    }

    pub fn broken(self, why: Refusal) {
        self.follow.end(State::Failed(why));
    }
}
