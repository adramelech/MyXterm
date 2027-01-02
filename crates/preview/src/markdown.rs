//! A Markdown file as formatted text (SFTP-113).
//!
//! The file comes from a server: nothing in it is loaded, opened or run. A link shows where it goes, so a text can't
//! pass for another address; a picture is its description; HTML is shown as it is written. A file is taken apart into
//! blocks of bounded size, so that drawing one never depends on what somebody wrote.

use crate::text::shown;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// Larger files are shown as they are.
pub const MAX_MARKDOWN: usize = 1 << 20;
/// A longer paragraph goes on in a block of its own.
const MAX_BLOCK: usize = 4000;
/// Of a table cell and of a link's address.
const MAX_CELL: usize = 400;
const MAX_CELLS: usize = 24;
const MAX_BLOCKS: usize = 50_000;
/// A short file can stand for a very large table; no real one of [`MAX_MARKDOWN`] comes near this.
const MAX_EVENTS: usize = 1_000_000;
/// Deeper lists and quotes are drawn at this depth.
const MAX_DEPTH: u8 = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
    /// Where a link goes or a picture lies; not a text of the file's author.
    pub address: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

pub type Line = Vec<Span>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Heading(u8),
    Text,
    /// One line of code. `first`, `last`: of its block.
    Code {
        first: bool,
        last: bool,
    },
    /// A table row, a cell in each of [`Block::parts`].
    Row {
        head: bool,
    },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: Kind,
    /// How many quotes and lists it is in.
    pub quote: u8,
    pub indent: u8,
    /// The first block of a list item: its sign or number.
    pub marker: Option<String>,
    /// One text; for a table row one for each cell.
    pub parts: Vec<Line>,
}

impl Block {
    /// Its text, with tabs between the cells of a table.
    pub fn plain(&self) -> String {
        let parts: Vec<String> = (self.parts.iter())
            .map(|p| p.iter().map(|s| s.text.as_str()).collect())
            .collect();
        let text = parts.join("\t");
        match &self.marker {
            Some(m) => format!("{m} {text}"),
            None => text,
        }
    }
}

pub struct Markdown {
    blocks: Vec<Block>,
}

impl Markdown {
    /// `None`: too large or too many parts, to be shown as it is.
    pub(crate) fn parse(text: &str) -> Option<Markdown> {
        if text.len() > MAX_MARKDOWN {
            return None;
        }
        let options = Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
        let mut b = Builder::default();
        for (n, event) in Parser::new_ext(text, options).enumerate() {
            if n > MAX_EVENTS || b.blocks.len() > MAX_BLOCKS {
                return None;
            }
            b.take(event);
        }
        b.end_text();
        (b.blocks.len() <= MAX_BLOCKS).then_some(Markdown { blocks: b.blocks })
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The first block at or after `from` (going round) that has `what`, whatever the case.
    pub fn find(&self, what: &str, from: usize, back: bool) -> Option<usize> {
        let what = what.to_lowercase();
        let n = self.blocks.len();
        if what.is_empty() || n == 0 {
            return None;
        }
        (0..n)
            .map(|i| if back { from + n - i } else { from + i } % n)
            .find(|&i| self.blocks[i].plain().to_lowercase().contains(&what))
    }
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    quote: u8,
    /// The open lists, with the next number of a numbered one.
    lists: Vec<Option<u64>>,
    marker: Option<String>,
    heading: Option<u8>,
    /// The text being read, and its length in characters.
    line: Line,
    len: usize,
    bold: u32,
    italic: u32,
    strike: u32,
    /// Open links and pictures: the address and where their text starts in `line`.
    links: Vec<(String, usize)>,
    /// The text of a code block or of HTML being read.
    code: Option<String>,
    /// The cells of the table row being read; `head`: of its first row.
    cells: Option<Vec<Line>>,
    head: bool,
}

impl Builder {
    fn push(&mut self, kind: Kind, parts: Vec<Line>) {
        self.blocks.push(Block {
            kind,
            quote: self.quote.min(MAX_DEPTH),
            indent: u8::try_from(self.lists.len()).map_or(MAX_DEPTH, |n| n.min(MAX_DEPTH)),
            marker: self.marker.take(),
            parts,
        });
    }

    /// What was read so far becomes a block.
    fn end_text(&mut self) {
        self.len = 0;
        if self.line.is_empty() && self.marker.is_none() {
            return;
        }
        let line = std::mem::take(&mut self.line);
        // A link that goes on in the next block starts there.
        self.links.iter_mut().for_each(|l| l.1 = 0);
        self.push(self.heading.map_or(Kind::Text, Kind::Heading), vec![line]);
    }

    fn add(&mut self, text: &str, code: bool) {
        let style = Style {
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link: !self.links.is_empty(),
            address: false,
        };
        for piece in pieces(text) {
            self.add_as(shown(piece, usize::MAX).0, style);
        }
    }

    fn add_as(&mut self, text: String, style: Style) {
        let n = text.chars().count();
        if self.cells.is_some() {
            if self.len >= MAX_CELL {
                return;
            }
            self.len += n;
            let mut text = text;
            if self.len > MAX_CELL {
                text = text.chars().take(MAX_CELL).collect();
                text.push('\u{2026}');
            }
            self.line.push(Span { text, style });
            return;
        }
        if self.len > 0 && self.len + n > MAX_BLOCK {
            self.end_text();
        }
        self.len += n;
        match self.line.last_mut() {
            Some(last) if last.style == style => last.text.push_str(&text),
            _ => self.line.push(Span { text, style }),
        }
    }

    fn end_link(&mut self, picture: bool) {
        let Some((to, from)) = self.links.pop() else {
            return;
        };
        let text: String = (self.line.iter().skip(from))
            .map(|s| s.text.as_str())
            .collect();
        let (mut to, more) = shown(&to, MAX_CELL);
        if more > 0 {
            to.push('\u{2026}');
        }
        if to.is_empty() || (!picture && text.trim() == to) {
            return;
        }
        let space = if text.is_empty() { "" } else { " " };
        let style = Style {
            address: true,
            ..Style::default()
        };
        self.add_as(format!("{space}({to})"), style);
    }

    fn end_code(&mut self) {
        let Some(code) = self.code.take() else {
            return;
        };
        let code = code.strip_suffix('\n').unwrap_or(&code);
        let lines: Vec<&str> = (code.split('\n').flat_map(pieces))
            .take(MAX_BLOCKS + 1)
            .collect();
        let last = lines.len() - 1;
        for (i, l) in lines.into_iter().enumerate() {
            let text = shown(l.strip_suffix('\r').unwrap_or(l), usize::MAX).0;
            let style = Style {
                code: true,
                ..Style::default()
            };
            let kind = Kind::Code {
                first: i == 0,
                last: i == last,
            };
            self.push(kind, vec![vec![Span { text, style }]]);
        }
    }

    fn take(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) | Event::Html(t) => match &mut self.code {
                Some(code) => code.push_str(&t),
                None => self.add(&t, false),
            },
            Event::Code(t) => self.add(&t, true),
            Event::InlineHtml(t) if is_break(&t) => self.line_break(),
            Event::HardBreak => self.line_break(),
            Event::InlineHtml(t) => self.add(&t, false),
            Event::SoftBreak => self.add(" ", false),
            Event::Rule => {
                self.end_text();
                self.push(Kind::Rule, Vec::new());
            }
            Event::TaskListMarker(done) => {
                self.marker = Some(if done { "\u{2611}" } else { "\u{2610}" }.into());
            }
            // Not switched on.
            Event::FootnoteReference(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                self.add(&t, false);
            }
        }
    }

    fn line_break(&mut self) {
        if self.cells.is_some() {
            return self.add(" ", false);
        }
        self.add_as("\n".into(), Style::default());
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push((dest_url.into(), self.line.len()));
            }
            Tag::TableHead | Tag::TableRow => {
                self.head = matches!(tag, Tag::TableHead);
                self.cells = Some(Vec::new());
            }
            Tag::TableCell => {}
            // The blocks: what a list item had before one is a block itself.
            Tag::Heading { level, .. } => {
                self.end_text_of_item();
                self.heading = Some(level as u8);
            }
            // The language of a code block is of no use without colours.
            Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::MetadataBlock(_) => {
                self.end_text_of_item();
                self.code = Some(String::new());
            }
            Tag::BlockQuote(_) => {
                self.end_text_of_item();
                self.quote = self.quote.saturating_add(1);
            }
            Tag::List(first) => {
                self.end_text_of_item();
                self.lists.push(first);
            }
            Tag::Item => {
                self.end_text_of_item();
                self.marker = Some(match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let marker = format!("{n}.");
                        *n = n.saturating_add(1);
                        marker
                    }
                    _ => "\u{2022}".into(),
                });
            }
            _ => self.end_text_of_item(),
        }
    }

    /// Text before a block that starts. A sign without text waits for the block.
    fn end_text_of_item(&mut self) {
        if !self.line.is_empty() {
            self.end_text();
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => self.end_link(false),
            TagEnd::Image => self.end_link(true),
            TagEnd::TableCell => {
                self.len = 0;
                let line = std::mem::take(&mut self.line);
                if let Some(cells) = &mut self.cells {
                    if cells.len() < MAX_CELLS {
                        cells.push(line);
                    } else if let Some(last) = cells.last_mut() {
                        // More columns than fit any window.
                        *last = vec![Span {
                            text: "\u{2026}".into(),
                            style: Style::default(),
                        }];
                    }
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                if let Some(cells) = self.cells.take() {
                    self.push(Kind::Row { head: self.head }, cells);
                }
            }
            TagEnd::Heading(_) => {
                self.end_text();
                self.heading = None;
            }
            TagEnd::CodeBlock | TagEnd::HtmlBlock | TagEnd::MetadataBlock(_) => self.end_code(),
            TagEnd::BlockQuote(_) => {
                self.end_text_of_item();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::List(_) => {
                self.end_text_of_item();
                self.lists.pop();
            }
            // An item without text is still there.
            TagEnd::Item => self.end_text(),
            _ => self.end_text_of_item(),
        }
    }
}

/// `<br>`, the one HTML tag that people write in Markdown tables and lists.
fn is_break(html: &str) -> bool {
    let inner = html.trim_start_matches('<').trim_end_matches('>');
    inner
        .trim_end_matches('/')
        .trim()
        .eq_ignore_ascii_case("br")
}

/// `text` in parts of at most [`MAX_BLOCK`] characters; one empty part for an empty text.
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let t = rest?;
        let (part, left) = match t.char_indices().nth(MAX_BLOCK) {
            Some((at, _)) => (&t[..at], Some(&t[at..])),
            None => (t, None),
        };
        rest = left;
        Some(part)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<Block> {
        Markdown::parse(text).expect("small").blocks
    }

    fn plain(text: &str) -> Vec<String> {
        read(text).iter().map(Block::plain).collect()
    }

    #[test]
    fn the_usual_parts_of_a_readme_are_blocks() {
        let b = read(
            "# Web *server*\n\nTwo\nlines  \nand **bold** `code`.\n\n---\n\n> quoted\n\n```sh\nls -l\n\npwd\n```\n",
        );
        assert_eq!(b[0].kind, Kind::Heading(1));
        assert_eq!(b[0].plain(), "Web server");
        assert!(b[0].parts[0][1].style.italic);
        assert_eq!(b[1].plain(), "Two lines\nand bold code.");
        assert!((b[1].parts[0].iter()).any(|s| s.style.bold && s.text == "bold"));
        assert!((b[1].parts[0].iter()).any(|s| s.style.code && s.text == "code"));
        assert_eq!(b[2].kind, Kind::Rule);
        assert_eq!((b[3].quote, b[3].plain().as_str()), (1, "quoted"));
        let code: Vec<_> = b[4..].iter().map(|b| (b.kind, b.plain())).collect();
        let kind = |first, last| Kind::Code { first, last };
        assert_eq!(
            code,
            [
                (kind(true, false), "ls -l".to_owned()),
                (kind(false, false), String::new()),
                (kind(false, true), "pwd".to_owned()),
            ]
        );
    }

    #[test]
    fn lists_keep_their_numbers_depth_and_ticks() {
        let b = read(
            "3. three\n4. four\n   - inner\n\n     more\n5.\n\n- [x] done\n- [ ] open\n- ```\n  code\n  ```\n",
        );
        let got: Vec<_> = b.iter().map(|b| (b.indent, b.plain())).collect();
        let want = [
            (1, "3. three"),
            (1, "4. four"),
            (2, "\u{2022} inner"),
            (2, "more"),
            (1, "5. "),
            (1, "\u{2611} done"),
            (1, "\u{2610} open"),
            (1, "\u{2022} code"),
        ];
        assert_eq!(got, want.map(|(d, t)| (d, t.to_owned())));
    }

    #[test]
    fn a_table_has_its_cells_and_its_head() {
        let b = read("| Host | Port |\n|---|--:|\n| web1<br>web2 | 22 |\n| a \\| b |\n");
        assert_eq!(b[0].kind, Kind::Row { head: true });
        assert_eq!(b[0].plain(), "Host\tPort");
        assert_eq!(b[1].kind, Kind::Row { head: false });
        assert_eq!(b[1].plain(), "web1 web2\t22");
        assert_eq!(b[2].plain(), "a | b\t");
    }

    #[test]
    fn a_link_says_where_it_goes_and_nothing_is_loaded() {
        assert_eq!(
            plain("[https://bank.example](https://evil.example) <https://a.example>"),
            ["https://bank.example (https://evil.example) https://a.example"]
        );
        assert_eq!(
            plain("x ![the plan](../img/plan.png) ![](a.png)"),
            ["x the plan (../img/plan.png) (a.png)"]
        );
        assert_eq!(
            plain("<script>go()</script>\n\na <b>c</b>"),
            ["<script>go()</script>", "a <b>c</b>"]
        );
    }

    #[test]
    fn hidden_and_control_characters_are_signs() {
        assert_eq!(
            plain("a\u{202e}b\u{1b}[2J [x](http://e\u{200b}.example)"),
            ["a<U+202E>b\u{241b}[2J x (http://e<U+200B>.example)"]
        );
        assert_eq!(plain("```\n\u{202e}x\n```"), ["<U+202E>x"]);
    }

    #[test]
    fn long_texts_go_on_in_blocks_of_bounded_size() {
        let long = "word ".repeat(20_000);
        let b = read(&long);
        assert!(b.len() > 20, "{}", b.len());
        assert!(
            b.iter()
                .all(|b| b.plain().chars().count() <= MAX_BLOCK + 10)
        );
        let whole: String = b.iter().map(Block::plain).collect();
        assert_eq!(whole.trim_end(), long.trim_end(), "nothing is left out");
        let code = format!("```\n{}\n```", "x".repeat(10_000));
        assert_eq!(read(&code).len(), 3);
        let cell = format!("| a |\n|---|\n| {} |", "y".repeat(10_000));
        assert_eq!(
            read(&cell)[1].plain().chars().count(),
            MAX_CELL + 1,
            "a cell is cut"
        );
    }

    /// What a hostile file can do: only take a bounded time and give a bounded answer.
    #[test]
    fn hostile_files_end_soon() {
        let n = 200_000;
        let table = format!(
            "{}\n{}\n{}",
            "|a".repeat(3000),
            "|-".repeat(3000),
            "|\n".repeat(3000)
        );
        for text in [
            "[".repeat(n),
            "`a".repeat(n / 2),
            "**a ".repeat(n / 4),
            "> ".repeat(n / 2),
            "- ".repeat(n / 2),
            "![[](".repeat(n / 5),
            "<!--".repeat(n / 4),
            "```\n".to_owned() + &"\n".repeat(n),
            table,
        ] {
            let started = std::time::Instant::now();
            let blocks = Markdown::parse(&text).map_or(0, |m| m.blocks.len());
            assert!(blocks <= MAX_BLOCKS, "{blocks}");
            assert!(
                started.elapsed().as_secs() < 20,
                "{:?} for {:?}",
                started.elapsed(),
                &text[..8]
            );
        }
        assert!(Markdown::parse(&"a\n".repeat(MAX_MARKDOWN)).is_none());
    }

    #[test]
    fn finding_goes_round_in_both_directions() {
        let m = Markdown::parse("# One\n\ntwo\n\nONE more\n").expect("small");
        assert_eq!(m.find("one", 1, false), Some(2));
        assert_eq!(m.find("one", 3, false), Some(0));
        assert_eq!(m.find("two", 0, true), Some(1));
        assert_eq!(m.find("three", 0, false), None);
    }
}
