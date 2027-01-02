//! What "Links on screen…" goes through: the links that a program marked, and the web addresses in the text, which a click
//! finds too. Most programs print plain addresses, so without them the keyboard had no way to one.

use super::*;

/// More than a person goes through. A hostile screen has no more.
const MOST: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScreenLink {
    pub(super) uri: String,
    pub(super) of: Of,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Of {
    Marked(LinkHit),
    /// Found in the text. `cut`: it may go on where nobody can see it.
    Text {
        cut: bool,
    },
}

impl ScreenLink {
    /// What is underlined while this one is chosen: only marked links have cells of their own.
    pub(super) fn key(&self) -> Option<myxterm_terminal::LinkKey> {
        match &self.of {
            Of::Marked(h) => Some(h.key.clone()),
            Of::Text { .. } => None,
        }
    }
}

fn width(s: &str) -> usize {
    s.chars()
        .map(|c| UnicodeWidthChar::width(c).unwrap_or(0))
        .sum()
}

/// The web addresses of a line with the columns they take, as [`url_at`] finds them under a click.
fn addresses(text: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let (mut out, mut col) = (Vec::new(), 0);
    for part in text.split_inclusive(ends_word) {
        let word = part.trim_end_matches(ends_word);
        if let Some(url) = url_of(word) {
            let at = col + word.find(&url).unwrap_or(0);
            out.push((at..at + width(&url), url));
            if out.len() == MOST {
                break;
            }
        }
        col += width(part);
    }
    out
}

impl TerminalView {
    /// The line under a cell, the cell's column in it, and whether the line may go on where nobody can see it.
    fn line_under(&self, col: u16, row: u16) -> Option<(String, usize, bool)> {
        // The whole line where long lines aren't wrapped (TERM-146): an address the pane's edge cuts is never opened cut.
        if let Some((text, at)) = self.session.long_line_at(col, row) {
            return Some((text, at, false));
        }
        // Nor is one that the terminal wrapped.
        let w = self.session.wrapped_line_at(col, row)?;
        Some((w.text, w.col, w.cut))
    }

    /// The text of the line under a cell, and the cell's column in it.
    pub(super) fn text_under(&self, col: u16, row: u16) -> Option<(String, usize)> {
        self.line_under(col, row).map(|(text, at, _)| (text, at))
    }

    /// The card of the web address under a cell, if there is one.
    pub(super) fn plain_link_at(&mut self, col: u16, row: u16, cx: &mut Context<Self>) -> bool {
        let Some((text, at, cut)) = self.line_under(col, row) else {
            return false;
        };
        let Some(url) = url_at(&text, at) else {
            return false;
        };
        let cut = cut && text.ends_with(&url);
        self.plain_link(url, cut, cx);
        true
    }

    /// In reading order.
    pub(super) fn links_on_screen(&self) -> Vec<ScreenLink> {
        let Size { cols, rows, .. } = self.session.size();
        let wide = usize::from(cols).max(1);
        let marked = self.session.visible_links();
        let place = |h: &LinkHit| (usize::from(h.row), usize::from(h.start_col));
        let mut out = Vec::new();
        for row in 0..rows {
            let Some((text, first, cut)) = self.line_under(0, row) else {
                continue;
            };
            let wraps = self.session.long_line_at(0, row).is_none();
            // A line over several rows is read once, from the row where it begins or the first one on screen.
            if wraps && row > 0 && first > 0 {
                continue;
            }
            for (at, uri) in addresses(&text) {
                if at.end <= first || (!wraps && at.start >= first + wide) {
                    continue;
                }
                let from = at.start.saturating_sub(first);
                let here = (usize::from(row) + from / wide, from % wide);
                let has_mark = marked.iter().any(|h| {
                    usize::from(h.row) == here.0
                        && (h.start_col..=h.end_col).contains(&(here.1 as u16))
                });
                if here.0 < usize::from(rows) && !has_mark {
                    let cut = cut && text.ends_with(&uri);
                    out.push((
                        here,
                        ScreenLink {
                            uri,
                            of: Of::Text { cut },
                        },
                    ));
                }
            }
        }
        out.truncate(MOST);
        out.extend(marked.into_iter().map(|h| {
            let uri = h.uri.clone();
            (
                place(&h),
                ScreenLink {
                    uri,
                    of: Of::Marked(h),
                },
            )
        }));
        out.sort_by_key(|(at, _)| *at);
        out.into_iter().map(|(_, l)| l).collect()
    }

    /// Enter on one of them.
    pub(super) fn activate_screen_link(&mut self, link: ScreenLink, cx: &mut Context<Self>) {
        match link.of {
            Of::Marked(hit) => self.activate_link(hit, cx),
            Of::Text { cut } => self.plain_link(link.uri, cut, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_addresses_of_a_line_are_those_that_a_click_finds() {
        let text = "see (https://a.example/x), \u{4f60}\u{597d} http://b.example:8400/?u=http://c.example. ftp://d.example x=http://e.example";
        let found = addresses(text);
        let urls: Vec<_> = found.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://a.example/x",
                "http://b.example:8400/?u=http://c.example"
            ]
        );
        for (at, url) in &found {
            for col in at.clone() {
                assert_eq!(url_at(text, col).as_ref(), Some(url));
            }
        }
        assert_eq!(addresses(&"http://a.example ".repeat(1000)).len(), MOST);
    }
}
