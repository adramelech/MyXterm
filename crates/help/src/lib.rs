//! The help pages (`docs/user`) and the third-party licences, inside the program (APP-108, APP-008). No UI here: a page
//! is a list of [`Block`]s, which a view draws one by one, so a long page costs only what is on screen.
//!
//! The pages are our own text, so the reader knows only the Markdown they use: headings, paragraphs, lists, quotes, code,
//! tables, `code`, **bold** and links. Anything else is shown as it is written.

include!(concat!(env!("OUT_DIR"), "/pages.rs"));

static LICENCES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/licences.deflate"));
/// The list is about 1.6 MB; more than this isn't it.
const MAX_LICENCES: usize = 16 << 20;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// A page and, perhaps, a heading in it.
    Page {
        name: String,
        anchor: Option<String>,
    },
    Web(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub code: bool,
    pub bold: bool,
    pub link: Option<Link>,
}

pub type Line = Vec<Span>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        text: Line,
        /// What a link to this heading names (GitHub's rule).
        anchor: String,
    },
    Paragraph(Line),
    /// `marker`: "•" or the number. `depth`: 0 for the outer list.
    Item {
        depth: usize,
        marker: String,
        text: Line,
    },
    Quote(Line),
    Code(Vec<String>),
    /// A table row. `head`: the titles.
    Row {
        cells: Vec<Line>,
        head: bool,
    },
}

/// The plain text of a line.
pub fn plain(line: &[Span]) -> String {
    line.iter().map(|s| s.text.as_str()).collect()
}

impl Block {
    pub fn plain(&self) -> String {
        match self {
            Block::Heading { text, .. }
            | Block::Paragraph(text)
            | Block::Quote(text)
            | Block::Item { text, .. } => plain(text),
            Block::Code(lines) => lines.join("\n"),
            Block::Row { cells, .. } => {
                let cells: Vec<String> = cells.iter().map(|c| plain(c)).collect();
                cells.join("  ")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub name: String,
    pub title: String,
    pub blocks: Vec<Block>,
}

impl Page {
    /// The title for a list: what comes before a colon.
    pub fn short(&self) -> &str {
        self.title.split(": ").next().unwrap_or(&self.title)
    }

    pub fn read(name: &str, text: &str) -> Page {
        let blocks = parse(text);
        let title = blocks.iter().find_map(|b| match b {
            Block::Heading { text, .. } => Some(plain(text)),
            _ => None,
        });
        Page {
            name: name.to_owned(),
            title: title.unwrap_or_else(|| name.to_owned()),
            blocks,
        }
    }

    /// The block a link's anchor names.
    pub fn find_anchor(&self, wanted: &str) -> Option<usize> {
        self.blocks
            .iter()
            .position(|b| matches!(b, Block::Heading { anchor, .. } if anchor == wanted))
    }
}

/// The page the help opens with.
const FIRST: &str = "START";

/// Every help page, by title.
pub fn pages() -> Vec<Page> {
    let mut all: Vec<Page> = PAGES.iter().map(|(n, t)| Page::read(n, t)).collect();
    all.sort_by_key(|p| (p.name != FIRST, p.title.to_lowercase()));
    all
}

/// The third-party licences of this build as lines of at most `width` characters, exactly as the file says it (a short
/// note in a build that isn't a release package). Long lines are broken at a space where there is one.
pub fn licence_lines(width: usize) -> Vec<String> {
    let text = miniz_oxide::inflate::decompress_to_vec_with_limit(LICENCES, MAX_LICENCES)
        .unwrap_or_default();
    let mut out = Vec::new();
    for line in String::from_utf8_lossy(&text).lines() {
        wrap(line, width.max(20), &mut out);
    }
    out
}

fn wrap(mut line: &str, width: usize, out: &mut Vec<String>) {
    while let Some((cut, _)) = line.char_indices().nth(width) {
        let at = line[..cut].rfind(' ').filter(|at| *at > cut / 2);
        out.push(line[..at.unwrap_or(cut)].to_owned());
        line = &line[at.map_or(cut, |at| at + 1)..];
    }
    out.push(line.to_owned());
}

/// What a search found in one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Index into the pages searched.
    pub page: usize,
    /// The first block with a word of the search.
    pub block: usize,
    score: u32,
}

/// Pages where every word of `query` occurs somewhere, the best first: a word in the title counts most, then one in a
/// heading.
pub fn search(pages: &[Page], query: &str) -> Vec<Hit> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<Hit> = Vec::new();
    for (page, p) in pages.iter().enumerate() {
        let title = p.title.to_lowercase();
        let mut found = vec![false; words.len()];
        let mut score = 0;
        for (w, f) in words.iter().zip(&mut found) {
            *f = title.contains(w.as_str());
            score += if *f { 100 } else { 0 };
        }
        // The block that has the most words; the first of equals.
        let mut best = (0, 0);
        for (i, b) in p.blocks.iter().enumerate() {
            let text = b.plain().to_lowercase();
            let mut here = 0;
            for (w, f) in words.iter().zip(&mut found) {
                if text.contains(w.as_str()) {
                    *f = true;
                    here += 1;
                }
            }
            if here > 0 {
                score += if matches!(b, Block::Heading { .. }) {
                    10
                } else {
                    1
                };
            }
            if here > best.0 {
                best = (here, i);
            }
        }
        if found.iter().all(|f| *f) {
            hits.push(Hit {
                page,
                block: best.1,
                score,
            });
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    hits
}

/// GitHub's rule for the anchor of a heading.
fn anchor_of(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

/// A list item's depth, marker and text.
fn item(line: &str) -> Option<(usize, String, &str)> {
    let rest = line.trim_start();
    let depth = (line.len() - rest.len()) / 2;
    if let Some(t) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        return Some((depth, "•".into(), t.trim_start()));
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let t = rest[digits..].strip_prefix(". ")?;
    (1..=3)
        .contains(&digits)
        .then(|| (depth, format!("{}.", &rest[..digits]), t.trim_start()))
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let t = line[level..].strip_prefix(' ')?;
    (1..=6).contains(&level).then(|| (level as u8, t.trim()))
}

fn cells(line: &str) -> Vec<Line> {
    let inner = line.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    // A bar inside `code` or after a backslash belongs to the text.
    let (mut out, mut cell, mut code, mut escaped) = (Vec::new(), String::new(), false, false);
    for c in inner.chars() {
        match c {
            '|' if escaped => {
                cell.pop();
                cell.push('|');
            }
            '|' if !code => out.push(std::mem::take(&mut cell)),
            _ => {
                code ^= c == '`';
                cell.push(c);
            }
        }
        escaped = c == '\\';
    }
    out.push(cell);
    out.iter().map(|c| spans(c.trim())).collect()
}

/// `|---|:--|`
fn is_rule(line: &str) -> bool {
    line.contains("--") && line.chars().all(|c| "|-: ".contains(c))
}

fn parse(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    // The paragraph, item or quote being read: its lines join into one.
    let mut open: Option<(Block, String)> = None;
    fn end(open: &mut Option<(Block, String)>, out: &mut Vec<Block>) {
        let Some((mut b, t)) = open.take() else {
            return;
        };
        if let Block::Paragraph(text) | Block::Quote(text) | Block::Item { text, .. } = &mut b {
            *text = spans(&t);
        }
        out.push(b);
    }
    let mut lines = text.lines().peekable();
    let mut in_table = false;
    while let Some(line) = lines.next() {
        let t = line.trim_start();
        let table = t.starts_with('|');
        if !table {
            in_table = false;
        }
        let ticks = t.bytes().take_while(|b| *b == b'`').count();
        if ticks >= 3 {
            end(&mut open, &mut out);
            let indent = line.len() - t.len();
            let mut code: Vec<String> = Vec::new();
            for l in lines.by_ref() {
                let bare = l.trim();
                if bare.len() >= ticks && bare.bytes().all(|b| b == b'`') {
                    break;
                }
                let own = l.len() - l.trim_start_matches(' ').len();
                code.push(l[own.min(indent)..].to_owned());
            }
            out.push(Block::Code(code));
        } else if t.is_empty() {
            end(&mut open, &mut out);
        } else if line.starts_with("    ") && open.is_none() {
            let mut code = vec![line[4..].to_owned()];
            while let Some(l) = lines.next_if(|l| l.starts_with("    ")) {
                code.push(l[4..].to_owned());
            }
            out.push(Block::Code(code));
        } else if table {
            end(&mut open, &mut out);
            if !is_rule(t) {
                out.push(Block::Row {
                    cells: cells(t),
                    head: !in_table && lines.peek().is_some_and(|l| is_rule(l)),
                });
            }
            in_table = true;
        } else if let Some((level, h)) = heading(line) {
            end(&mut open, &mut out);
            let text = spans(h);
            let anchor = anchor_of(&plain(&text));
            out.push(Block::Heading {
                level,
                text,
                anchor,
            });
        } else if let Some((depth, marker, first)) = item(line) {
            end(&mut open, &mut out);
            let text = Line::new();
            open = Some((
                Block::Item {
                    depth,
                    marker,
                    text,
                },
                first.to_owned(),
            ));
        } else if let Some(q) = t.strip_prefix("> ") {
            match &mut open {
                Some((Block::Quote(_), text)) => {
                    text.push(' ');
                    text.push_str(q);
                }
                _ => {
                    end(&mut open, &mut out);
                    open = Some((Block::Quote(Line::new()), q.to_owned()));
                }
            }
        } else if let Some((_, text)) = &mut open {
            text.push(' ');
            text.push_str(t);
        } else {
            open = Some((Block::Paragraph(Line::new()), t.to_owned()));
        }
    }
    end(&mut open, &mut out);
    out
}

fn link(target: &str) -> Option<Link> {
    if target.starts_with("https://") || target.starts_with("http://") {
        return Some(Link::Web(target.to_owned()));
    }
    let (file, anchor) = match target.split_once('#') {
        Some((f, a)) => (f, Some(a.to_owned())),
        None => (target, None),
    };
    let name = file.strip_suffix(".md")?;
    (!name.contains('/')).then(|| Link::Page {
        name: name.to_owned(),
        anchor,
    })
}

fn spans(text: &str) -> Line {
    let mut out = Line::new();
    inline(text, false, &mut out);
    out
}

fn inline(mut rest: &str, bold: bool, out: &mut Line) {
    let mut text = String::new();
    let flush = |text: &mut String, out: &mut Line| {
        if !text.is_empty() {
            out.push(Span {
                text: std::mem::take(text),
                bold,
                ..Span::default()
            });
        }
    };
    while let Some(c) = rest.chars().next() {
        // `code`, with as many ticks at the end as at the start.
        if c == '`' {
            let n = rest.bytes().take_while(|b| *b == b'`').count();
            let (ticks, after) = rest.split_at(n);
            if let Some(at) = after.find(ticks) {
                flush(&mut text, out);
                let inner = &after[..at];
                let inner = match inner.strip_prefix(' ').and_then(|i| i.strip_suffix(' ')) {
                    Some(i) if n > 1 => i,
                    _ => inner,
                };
                out.push(Span {
                    text: inner.to_owned(),
                    code: true,
                    bold,
                    link: None,
                });
                rest = &after[at + n..];
                continue;
            }
        }
        if !bold
            && let Some(after) = rest.strip_prefix("**")
            && let Some(at) = after.find("**").filter(|at| *at > 0)
        {
            flush(&mut text, out);
            inline(&after[..at], true, out);
            rest = &after[at + 2..];
            continue;
        }
        if c == '['
            && let Some(mid) = rest.find("](")
            && let Some(len) = rest[mid + 2..].find(')')
            && !rest[1..mid].contains('[')
            && let Some(l) = link(&rest[mid + 2..mid + 2 + len])
        {
            flush(&mut text, out);
            let mut inner = Line::new();
            inline(&rest[1..mid], bold, &mut inner);
            out.extend(inner.into_iter().map(|s| Span {
                link: Some(l.clone()),
                ..s
            }));
            rest = &rest[mid + 2 + len + 1..];
            continue;
        }
        // `\|`, `\*`: the character itself.
        if c == '\\' && rest[1..].starts_with(['|', '*', '_', '`', '[', '\\']) {
            text.push(rest.as_bytes()[1] as char);
            rest = &rest[2..];
            continue;
        }
        text.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut text, out);
}

#[cfg(test)]
mod tests;
