//! What a web page put on the clipboard (PROTO-008, threat model T2): a click on a device's page can copy a command
//! without a question. The clipboard's change number is looked at when the page gets the keyboard and when it loses it,
//! never in between. If it changed there, a paste of that content into a terminal waits on its card, however short it
//! is. The content itself is never read here.

use std::cell::RefCell;

#[derive(Default)]
struct Watch {
    /// The tab whose page has the keyboard, and the clipboard's number when it got it.
    since: Option<(u64, u64)>,
    /// The number a page left behind, and the page's host.
    page: Option<(u64, String)>,
}

thread_local! {
    static WATCH: RefCell<Watch> = RefCell::default();
}

#[cfg(test)]
thread_local! {
    pub(crate) static COUNT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn count() -> Option<u64> {
    #[cfg(test)]
    return Some(COUNT.get());
    #[cfg(not(test))]
    myxterm_webview::clipboard_count()
}

/// The page of `tab` got the keyboard.
fn page_came(tab: u64) {
    WATCH.with_borrow_mut(|w| w.since = count().map(|now| (tab, now)));
}

/// MyXterm itself just wrote to the clipboard, perhaps while a page had the keyboard.
pub(crate) fn own_copy() {
    WATCH.with_borrow_mut(|w| {
        if let (Some((_, since)), Some(now)) = (&mut w.since, count()) {
            *since = now;
        }
    });
}

/// The page of `tab`, at `host`, lost the keyboard or is gone.
fn page_left(tab: u64, host: &str) {
    WATCH.with_borrow_mut(|w| {
        if let Some((_, since)) = w.since.take_if(|(t, _)| *t == tab)
            && let Some(now) = count()
            && since != now
        {
            w.page = Some((now, host.to_owned()));
        }
    });
}

/// Watches one page for as long as it lives; closed with the keyboard in it counts as left.
pub(crate) struct Page {
    tab: u64,
    host: String,
}

impl Page {
    pub(crate) fn new(tab: u64, host: String) -> Page {
        Page { tab, host }
    }

    pub(crate) fn came(&self) {
        page_came(self.tab);
    }

    pub(crate) fn left(&self) {
        page_left(self.tab, &self.host);
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.left();
    }
}

/// The host whose page wrote what is on the clipboard now.
pub(crate) fn from_page() -> Option<String> {
    let now = count()?;
    WATCH.with_borrow(|w| {
        w.page
            .as_ref()
            .filter(|(at, _)| *at == now)
            .map(|(_, host)| host.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copied() {
        COUNT.set(COUNT.get() + 1);
    }

    #[test]
    fn only_what_changed_while_the_page_had_the_keyboard_is_the_pages() {
        copied();
        page_came(1);
        page_left(1, "192.0.2.1");
        assert_eq!(from_page(), None, "nothing was copied there");
        page_came(1);
        copied();
        page_left(1, "192.0.2.1");
        assert_eq!(from_page().as_deref(), Some("192.0.2.1"));
        // Another page that copies nothing changes nothing; the next copy anywhere ends it.
        page_came(1);
        page_left(1, "192.0.2.2");
        assert_eq!(from_page().as_deref(), Some("192.0.2.1"));
        copied();
        assert_eq!(from_page(), None);
        page_came(1);
        copied();
        own_copy();
        page_left(1, "192.0.2.2");
        assert_eq!(from_page(), None, "MyXterm's own Copy address");
        copied();
        page_left(1, "192.0.2.2");
        assert_eq!(from_page(), None, "it never had the keyboard");
        // Closed with the keyboard in it; one that goes away behind it says nothing.
        let (a, b) = (
            Page::new(1, "192.0.2.1".into()),
            Page::new(2, "192.0.2.2".into()),
        );
        a.came();
        copied();
        drop(b);
        assert_eq!(from_page(), None);
        drop(a);
        assert_eq!(from_page().as_deref(), Some("192.0.2.1"));
    }
}
