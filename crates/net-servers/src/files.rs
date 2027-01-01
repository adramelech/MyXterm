//! The servers that hand out one folder.

use crate::share::Share;
use crate::{Door, Env, Hub, Kind, Service, Services, Serving, StartError, Via, http, tftp};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tftp {
    pub port: u16,
    pub uploads: bool,
    /// An upload may take the place of a file that is there.
    pub overwrite: bool,
}

#[derive(Clone, Debug)]
pub struct Files {
    pub folder: PathBuf,
    /// This person's places, for the check of the folder.
    pub env: Env,
    pub tftp: Option<Tftp>,
    pub http: Option<u16>,
}

impl Files {
    /// Opens the folder, which may take a while.
    pub fn services(self) -> Result<Services, StartError> {
        if self.tftp.is_none() && self.http.is_none() {
            return Err(StartError::Nothing);
        }
        let up = self.tftp.is_some_and(|t| t.uploads);
        let over = self.tftp.is_some_and(|t| t.overwrite);
        let share = Arc::new(Share::open(&self.folder, &self.env, up, over)?);
        let one = |kind, port| -> Box<dyn Service> {
            Box::new(OneFolder {
                kind,
                port,
                share: Arc::clone(&share),
            })
        };
        let tftp = self.tftp.map(|t| one(Kind::Tftp, t.port));
        let http = self.http.map(|p| one(Kind::Http, p));
        Ok(tftp.into_iter().chain(http).collect())
    }
}

struct OneFolder {
    kind: Kind,
    port: u16,
    share: Arc<Share>,
}

impl Service for OneFolder {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        match self.kind {
            Kind::Tftp => vec![(Via::Udp, self.port)],
            _ => vec![(Via::Tcp, self.port)],
        }
    }

    fn serve(self: Box<Self>, mut doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        Box::pin(async move {
            match doors.pop() {
                Some(Door::Udp(d)) => tftp::serve(d, hub, self.share).await,
                Some(Door::Tcp(d)) => http::serve(d, hub, self.share).await,
                None => std::io::ErrorKind::NotConnected.into(),
            }
        })
    }
}
