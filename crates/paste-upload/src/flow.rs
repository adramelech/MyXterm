//! An upload that ends, and whether its path may still be typed.

/// Counters of one pane; two equal ones mean nothing happened in between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    /// Grows with everything the person sends to the shell.
    pub typed: u64,
    /// Grows with every session the pane starts.
    pub session: u64,
    /// Grows whenever the file connection is replaced or lost.
    pub connection: u64,
}

/// Why a path is offered to copy and not typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Something was typed since: the path would land in the middle of it.
    Typed,
    /// The pane has another session, or another connection, than the one the file went over.
    Reconnected,
    /// The pane can't take input now (ended, locked, a question is open).
    CannotType,
    /// The shell is on another machine (or in a container) than the file.
    Elsewhere,
    /// A Windows host: which shell runs there, and how it quotes, isn't known.
    WindowsHost,
    /// The path can't be written safely on a command line.
    NoQuoting,
}

/// Where the shell is, compared with the host the file goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Here,
    Elsewhere,
    Windows,
}

/// `None`: type it.
pub fn may_type(start: Moment, now: Moment, can_type: bool, shell: Shell) -> Option<Why> {
    if start.session != now.session || start.connection != now.connection {
        return Some(Why::Reconnected);
    }
    match shell {
        Shell::Elsewhere => return Some(Why::Elsewhere),
        Shell::Windows => return Some(Why::WindowsHost),
        Shell::Here => {}
    }
    if start.typed != now.typed {
        return Some(Why::Typed);
    }
    (!can_type).then_some(Why::CannotType)
}

/// How one transfer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// It arrived, at this path.
    At(String),
    Failed(String),
    Cancelled,
}

/// The transfers of one paste.
#[derive(Debug, Default)]
pub struct Uploads {
    items: Vec<(u64, Option<End>)>,
}

impl Uploads {
    pub fn new(ids: &[u64]) -> Uploads {
        Uploads {
            items: ids.iter().map(|id| (*id, None)).collect(),
        }
    }

    /// The ones still under way.
    pub fn waiting(&self) -> impl Iterator<Item = u64> + '_ {
        (self.items.iter()).filter_map(|(id, end)| end.is_none().then_some(*id))
    }

    /// Notes how `id` ended. `true`: that was one of these, and the last one.
    pub fn ended(&mut self, id: u64, end: End) -> bool {
        let Some(item) = (self.items.iter_mut()).find(|(i, e)| *i == id && e.is_none()) else {
            return false;
        };
        item.1 = Some(end);
        self.waiting().next().is_none()
    }

    /// Everything still under way ended the same way (the connection went).
    pub fn all_failed(&mut self, why: &str) {
        for (_, end) in &mut self.items {
            end.get_or_insert_with(|| End::Failed(why.to_string()));
        }
    }

    /// Where the ones that arrived are, in the order of the paste.
    pub fn arrived(&self) -> Vec<String> {
        (self.items.iter())
            .filter_map(|(_, e)| match e {
                Some(End::At(path)) => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn complete(&self) -> bool {
        self.arrived().len() == self.items.len()
    }

    /// The first failure's reason.
    pub fn error(&self) -> Option<&str> {
        self.items.iter().find_map(|(_, e)| match e {
            Some(End::Failed(why)) => Some(why.as_str()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Moment = Moment {
        typed: 3,
        session: 1,
        connection: 2,
    };

    #[test]
    fn a_path_is_typed_only_where_nothing_changed() {
        assert_eq!(may_type(START, START, true, Shell::Here), None);
        let typed = Moment { typed: 4, ..START };
        assert_eq!(may_type(START, typed, true, Shell::Here), Some(Why::Typed));
        for other in [
            Moment {
                session: 2,
                ..START
            },
            Moment {
                connection: 3,
                ..START
            },
        ] {
            assert_eq!(
                may_type(START, other, true, Shell::Here),
                Some(Why::Reconnected)
            );
        }
        assert_eq!(
            may_type(START, START, false, Shell::Here),
            Some(Why::CannotType)
        );
        assert_eq!(
            may_type(START, START, true, Shell::Elsewhere),
            Some(Why::Elsewhere)
        );
        assert_eq!(
            may_type(START, START, true, Shell::Windows),
            Some(Why::WindowsHost)
        );
    }

    #[test]
    fn the_last_end_counts_and_the_order_stays() {
        let mut u = Uploads::new(&[7, 8, 9]);
        assert!(!u.ended(9, End::At("/c".into())));
        assert!(!u.ended(1, End::Cancelled), "another upload's");
        assert!(!u.ended(7, End::At("/a".into())));
        assert_eq!(u.waiting().collect::<Vec<_>>(), [8]);
        assert!(u.ended(8, End::Failed("full".into())));
        assert!(!u.ended(8, End::At("/b".into())), "once");
        assert_eq!(u.arrived(), ["/a", "/c"]);
        assert!(!u.complete());
        assert_eq!(u.error(), Some("full"));
        let mut lost = Uploads::new(&[1]);
        lost.all_failed("gone");
        assert_eq!((lost.arrived().len(), lost.error()), (0, Some("gone")));
    }
}
