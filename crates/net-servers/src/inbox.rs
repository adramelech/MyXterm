//! What the servers told and the page hasn't read yet. It never holds more than [`KEPT`] transfers, however fast somebody
//! asks: a newer word about a transfer takes the place of the older one, and the oldest go first.

use crate::{Event, GuestNews, Transfer};
use std::collections::VecDeque;
use std::sync::Mutex;

/// Transfers a page shows at most.
pub const SHOWN: usize = 100;
/// Enough that whatever falls out is older than [`SHOWN`] others: at most `MAX_TRANSFERS` can be news of old ones.
const KEPT: usize = SHOWN + 2 * crate::MAX_TRANSFERS;

#[derive(Default)]
struct News {
    transfers: VecDeque<Transfer>,
    guests: VecDeque<GuestNews>,
    quiet: u64,
    listening: Option<Event>,
    soon: bool,
    fresh: bool,
    ended: Option<Event>,
}

#[derive(Default)]
pub struct Inbox(Mutex<News>);

impl Inbox {
    /// From how many transfers at most a page can show.
    pub const SHOWN: usize = SHOWN;

    pub fn put(&self, e: Event) {
        let mut n = self.0.lock().unwrap_or_else(|p| p.into_inner());
        match e {
            Event::Transfer(t) => match n.transfers.iter_mut().rfind(|o| o.id == t.id) {
                Some(old) => *old = t,
                None => {
                    if n.transfers.len() == KEPT {
                        n.transfers.pop_front();
                    }
                    n.transfers.push_back(t);
                }
            },
            Event::Guest(g) => {
                // Who left has nothing more to say about coming.
                n.guests.retain(|o| o.id != g.id);
                if n.guests.len() == KEPT {
                    n.guests.pop_front();
                }
                n.guests.push_back(g);
            }
            Event::Quiet(more) => n.quiet += more,
            Event::EndsSoon => n.soon = true,
            Event::Fresh => n.fresh = true,
            Event::Listening(_) => n.listening = Some(e),
            Event::Ended(_) => n.ended = Some(e),
        }
    }

    /// Everything so far, in the order a page needs it.
    pub fn take(&self) -> Vec<Event> {
        let n = std::mem::take(&mut *self.0.lock().unwrap_or_else(|p| p.into_inner()));
        let quiet = (n.quiet > 0).then_some(Event::Quiet(n.quiet));
        (n.listening.into_iter())
            .chain(n.transfers.into_iter().map(Event::Transfer))
            .chain(n.guests.into_iter().map(Event::Guest))
            .chain(quiet)
            .chain(n.fresh.then_some(Event::Fresh))
            .chain(n.soon.then_some(Event::EndsSoon))
            .chain(n.ended)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{End, Kind, State};

    #[test]
    fn it_stays_small_and_loses_no_end() {
        let t = |id: u64, done: u64| {
            Event::Transfer(Transfer {
                id,
                kind: Kind::Http,
                client: [192, 0, 2, 1].into(),
                name: "f".into(),
                upload: false,
                done,
                total: None,
                state: State::Done,
            })
        };
        let b = Inbox::default();
        b.put(Event::Listening(Vec::new()));
        for i in 0..50_000 {
            b.put(t(i, 0));
            b.put(t(i, 9));
            b.put(Event::Quiet(1));
        }
        b.put(Event::Ended(End::Stopped));
        let all = b.take();
        assert_eq!(all.len(), KEPT + 3);
        assert_eq!(all[0], Event::Listening(Vec::new()));
        assert_eq!(all[KEPT], t(49_999, 9));
        assert_eq!(
            all[KEPT + 1..],
            [Event::Quiet(50_000), Event::Ended(End::Stopped)]
        );
        assert!(b.take().is_empty());
    }
}
