//! What MyXterm says to a tmux in control mode (TERM-113): one command per line.
//!
//! Windows and panes are named by tmux's own numbers. Free text (a window's name, a paste) goes only through
//! [`quoted`]: nothing in it can end the string, start another command or be expanded.

use crate::layout::MAX_CELLS;

/// A tmux's version; the letter of `3.2a` doesn't matter to us.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u16, pub u16);

/// The oldest one whose windows can be tabs. Before it tmux couldn't stop a pane's output for a slow connection: it kept
/// all of it in memory, on the host, however much came.
pub const OLDEST: Version = Version(3, 2);

impl Version {
    /// `3.2a`, `tmux 3.4`, `next-3.6`. No text is an old one, which doesn't know its version. Anything else (`master`,
    /// `openbsd-7.4`) counts as a new one: whether it can what tabs need, [`PAUSE_AFTER`]'s answer says.
    pub fn read(text: &str) -> Version {
        let t = text.trim().trim_start_matches("tmux ");
        let t = t.trim_start_matches("next-");
        let mut parts = t.splitn(2, '.').map(|p| {
            let end = p.find(|c: char| !c.is_ascii_digit()).unwrap_or(p.len());
            p[..end].parse::<u16>().ok()
        });
        match (parts.next().flatten(), parts.next().flatten()) {
            (Some(a), Some(b)) => Version(a, b),
            _ if t.is_empty() => Version(0, 0),
            _ => Version(3, 4),
        }
    }
}

/// `text` as one string of tmux's command language.
pub fn quoted(text: &str) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(text.len() + 2);
    s.push('"');
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == ' ' || (!c.is_ascii() && !c.is_control()) {
            s.push(c);
        } else if c != '\0' {
            // Every other byte by its number.
            let mut b = [0; 4];
            for b in c.encode_utf8(&mut b).bytes() {
                let _ = write!(s, "\\{b:03o}");
            }
        }
    }
    s.push('"');
    s
}

/// Who answers: version, server, session. The name comes last: it may hold spaces.
pub const HELLO: &str =
    "display-message -p \"#{version} #{pid} #{start_time} #{session_id} #{session_name}\"";

/// The session's windows, for [`window`].
pub const WINDOWS: &str = "list-windows -F \"#{window_id} #{window_index} #{window_active} #{pane_id} #{window_layout} #{window_visible_layout} #{window_name}\"";

/// What [`HELLO`] is answered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub version: Version,
    /// The version as the host calls it, for showing.
    pub version_text: String,
    /// Which tmux server this is: numbers of windows and panes are good as long as it runs.
    pub server: (u32, u64),
    pub session: u32,
    pub name: String,
}

pub fn hello(line: &str) -> Option<Hello> {
    let mut f = line.trim_end().splitn(5, ' ');
    let version = f.next()?;
    Some(Hello {
        version: Version::read(version),
        version_text: crate::shown(version).chars().take(20).collect(),
        server: (f.next()?.parse().ok()?, f.next()?.parse().ok()?),
        session: f.next()?.strip_prefix('$')?.parse().ok()?,
        name: crate::shown(f.next()?),
    })
}

/// A line of [`WINDOWS`]' answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window<'a> {
    pub id: u32,
    pub index: u32,
    pub active: bool,
    /// Its active pane.
    pub pane: u32,
    pub all: &'a str,
    pub shown: &'a str,
    pub name: String,
}

pub fn window(line: &str) -> Option<Window<'_>> {
    let mut f = line.trim_end_matches(['\r', '\n']).splitn(7, ' ');
    Some(Window {
        id: f.next()?.strip_prefix('@')?.parse().ok()?,
        index: f.next()?.parse().ok()?,
        active: f.next()? == "1",
        pane: f.next()?.strip_prefix('%')?.parse().ok()?,
        all: f.next()?,
        shown: f.next()?,
        name: crate::shown(f.next()?),
    })
}

/// Lets a slow connection make tmux wait: after two seconds it stops a pane's output and says so. Refused by a tmux
/// before 3.2.
pub const PAUSE_AFTER: &str = "refresh-client -f pause-after=2";

/// Does nothing but have an answer. tmux 3.8 can stop a pane's output for a slow connection and forget to say so until
/// it writes something else.
pub const ANSWER: &str = "display-message -p \"\"";

pub fn go_on(pane: u32) -> String {
    format!("refresh-client -A \"%{pane}:continue\"")
}

fn cells(n: u16) -> u16 {
    n.clamp(2, MAX_CELLS)
}

/// The room for windows, as if this were a terminal of that size.
pub fn size((w, h): (u16, u16)) -> String {
    format!("refresh-client -C {},{}", cells(w), cells(h))
}

/// The room for one window; older versions don't know it.
pub fn window_size(window: u32, (w, h): (u16, u16)) -> String {
    format!("refresh-client -C @{window}:{}x{}", cells(w), cells(h))
}

/// Most bytes of typing in one command.
pub const TYPED: usize = 256;

/// Appends what types `bytes` (at most [`TYPED`]) into a pane.
pub fn typed(out: &mut Vec<u8>, pane: u32, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.extend_from_slice(format!("send-keys -t %{pane} -H").as_bytes());
    for b in bytes {
        out.extend_from_slice(&[b' ', HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]]);
    }
    out.push(b'\n');
}

/// Leaves tmux's copy mode, in which typing would be its commands. An error if the pane isn't in it. No `if-shell`: the
/// command inside it answers once more, and answers are counted.
pub fn leave_mode(pane: u32) -> String {
    format!("send-keys -t %{pane} -X cancel")
}

/// Pastes `text` the way tmux does: in one piece for a program that asked for that (bracketed paste), which only tmux
/// knows for sure. `buffer`: a name of our own for tmux's paste buffer, gone afterwards.
pub fn paste(pane: u32, buffer: &str, text: &str) -> Vec<String> {
    const PIECE: usize = 4096;
    let mut v = Vec::with_capacity(text.len() / PIECE + 2);
    let mut rest = text;
    while !rest.is_empty() {
        let mut n = rest.len().min(PIECE);
        while !rest.is_char_boundary(n) {
            n -= 1;
        }
        let add = if v.is_empty() { "" } else { "-a " };
        v.push(format!(
            "set-buffer {add}-b {} -- {}",
            quoted(buffer),
            quoted(&rest[..n])
        ));
        rest = &rest[n..];
    }
    if !v.is_empty() {
        v.push(format!(
            "paste-buffer -p -r -d -b {} -t %{pane}",
            quoted(buffer)
        ));
    }
    v
}

/// After a refused [`paste`]: its text doesn't stay in tmux.
pub fn forget(buffer: &str) -> String {
    format!("delete-buffer -b {}", quoted(buffer))
}

/// A new pane beside or below `pane`, in the folder its program is in. Answers with `@window %pane`.
/// `-d`: other terminals on this session stay where they are.
pub fn split(pane: u32, below: bool) -> String {
    let way = if below { "-v" } else { "-h" };
    format!(
        "split-window -d {way} -t %{pane} -c \"#{{pane_current_path}}\" -P -F \"#{{window_id}} #{{pane_id}}\""
    )
}

/// A new window after `window`. Answers like [`split`].
pub fn new_window(window: u32) -> String {
    format!(
        "new-window -d -a -t @{window} -c \"#{{pane_current_path}}\" -P -F \"#{{window_id}} #{{pane_id}}\""
    )
}

/// The answer of [`split`] and [`new_window`].
pub fn opened(line: &str) -> Option<(u32, u32)> {
    let (w, p) = line.trim().split_once(' ')?;
    Some((
        w.strip_prefix('@')?.parse().ok()?,
        p.strip_prefix('%')?.parse().ok()?,
    ))
}

pub fn kill_pane(pane: u32) -> String {
    format!("kill-pane -t %{pane}")
}

pub fn kill_window(window: u32) -> String {
    format!("kill-window -t @{window}")
}

/// `None`: nothing is left of the name.
pub fn rename(window: u32, name: &str) -> Option<String> {
    let name = crate::shown(name.trim());
    // `#` starts a format there.
    (!name.is_empty()).then(|| {
        format!(
            "rename-window -t @{window} -- {}",
            quoted(&name.replace('#', "##"))
        )
    })
}

pub fn resize_pane(pane: u32, axis: crate::layout::Axis, cells: u16) -> String {
    let side = match axis {
        crate::layout::Axis::Cols => "-x",
        crate::layout::Axis::Rows => "-y",
    };
    format!(
        "resize-pane -t %{pane} {side} {}",
        cells.clamp(1, MAX_CELLS)
    )
}

/// Moves the line beside a pane by `cells`, as tmux's own keys do. `right`: right or down.
pub fn nudge(pane: u32, axis: crate::layout::Axis, right: bool, cells: u16) -> String {
    let way = match (axis, right) {
        (crate::layout::Axis::Cols, false) => 'L',
        (crate::layout::Axis::Cols, true) => 'R',
        (crate::layout::Axis::Rows, false) => 'U',
        (crate::layout::Axis::Rows, true) => 'D',
    };
    format!(
        "resize-pane -t %{pane} -{way} {}",
        cells.clamp(1, MAX_CELLS)
    )
}

/// Shows only this pane of its window, or all again.
pub fn zoom(pane: u32) -> String {
    format!("resize-pane -Z -t %{pane}")
}

pub fn equal(window: u32) -> String {
    format!("select-layout -E -t @{window}")
}

pub fn next_layout(window: u32) -> String {
    format!("next-layout -t @{window}")
}

/// Most lines of scrollback that are fetched.
pub const HISTORY: u32 = 5000;

/// What [`paint`] and [`repaint`] ask first; read by [`crate::paint::State`].
const STATE: &str = "#{history_size} #{pane_width} #{pane_height} #{cursor_x} #{cursor_y} #{scroll_region_upper} #{scroll_region_lower} #{?alternate_on,1,0} #{?cursor_flag,1,0} #{?insert_flag,1,0} #{?keypad_cursor_flag,1,0} #{?keypad_flag,1,0} #{?origin_flag,1,0} #{?wrap_flag,1,0} #{?mouse_standard_flag,1,0} #{?mouse_button_flag,1,0} #{?mouse_all_flag,1,0} #{?mouse_utf8_flag,1,0} #{?mouse_sgr_flag,1,0} #{?bracket_paste_flag,1,0} #{alternate_saved_x} #{alternate_saved_y}";

/// The answers of [`repaint`], in order; [`paint`] has [`Part::History`] and [`Part::Saved`] after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    State,
    /// The rows of the screen, with colours.
    Rows,
    /// The same as lines, without: says which rows belong together.
    Lines,
    /// The scrollback, as lines, with colours.
    History,
    /// The normal screen behind a full-screen program.
    Saved,
}

pub const REPAINT: &[Part] = &[Part::State, Part::Rows, Part::Lines];
pub const PAINT: &[Part] = &[
    Part::State,
    Part::Rows,
    Part::Lines,
    Part::History,
    Part::Saved,
];

/// Asks for `parts` of a pane in one go, so they belong to the same moment. The last answer is `proof`: a text no
/// program in a pane knows. What a pane shows can look like the end of an answer and more; without the proof after it
/// nothing of that counts.
pub fn capture(pane: u32, parts: &[Part], proof: &str) -> String {
    let mut s = String::with_capacity(1400);
    for p in parts {
        if !s.is_empty() {
            s.push_str(" ; ");
        }
        s += &match p {
            Part::State => format!("display-message -p -t %{pane} \"{STATE}\""),
            Part::Rows => format!("capture-pane -peN -t %{pane}"),
            Part::Lines => format!("capture-pane -pJ -t %{pane}"),
            Part::History => format!("capture-pane -peJ -S -{HISTORY} -E -1 -t %{pane}"),
            Part::Saved => format!("capture-pane -peqaN -t %{pane}"),
        };
    }
    s.push_str(" ; display-message -p ");
    s += &quoted(proof);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        for (t, v) in [
            ("3.2a", (3, 2)),
            ("tmux 3.0a", (3, 0)),
            ("next-3.6", (3, 6)),
            ("2.9", (2, 9)),
            ("3.10", (3, 10)),
            ("master", (3, 4)),
            ("openbsd-7.4", (3, 4)),
            ("", (0, 0)),
        ] {
            assert_eq!(Version::read(t), Version(v.0, v.1), "{t}");
        }
        assert!(Version::read("3.1c") < OLDEST && Version::read("3.2a") >= OLDEST);
    }

    /// Nothing a name or a paste holds is more than text to tmux.
    #[test]
    fn free_text_stays_inside_its_string() {
        let evil = "a\"; kill-server; \"$HOME #{pid} \\ 'x' \n\r\x1b~{}%0 é 漢\0";
        let q = quoted(evil);
        let inside = &q[1..q.len() - 1];
        assert!(
            inside
                .chars()
                .all(|c| { c.is_ascii_alphanumeric() || c == ' ' || c == '\\' || !c.is_ascii() })
        );
        for (i, _) in inside.match_indices('\\') {
            assert!(inside[i + 1..i + 4].bytes().all(|b| b.is_ascii_digit()));
        }
        assert!(inside.contains("é 漢") && inside.contains("\\012\\015\\033"));
        assert_eq!(rename(1, " \x07 "), None);
        assert_eq!(
            rename(1, "a#b\n").unwrap(),
            "rename-window -t @1 -- \"a\\043\\043b\""
        );
    }

    #[test]
    fn a_long_paste_goes_in_pieces_of_whole_characters() {
        let text = "ж".repeat(5000);
        let v = paste(7, "b", &text);
        assert_eq!(v.len(), 4);
        assert!(v[0].starts_with("set-buffer -b \"b\" -- \"ж"));
        assert!(v[1].starts_with("set-buffer -a -b "));
        assert_eq!(v[3], "paste-buffer -p -r -d -b \"b\" -t %7");
        assert_eq!(
            v.iter().map(|l| l.matches('ж').count()).sum::<usize>(),
            5000
        );
        assert!(paste(7, "b", "").is_empty());
    }

    #[test]
    fn answers_are_read() {
        let h = hello("3.2a 4711 1798304624 $3 my work").unwrap();
        assert_eq!(
            (h.version, h.server, h.session),
            (Version(3, 2), (4711, 1798304624), 3)
        );
        assert_eq!(h.name, "my work");
        let l = "@4 2 1 %9 b69d,90x25,0,0,9 b69d,90x25,0,0,9 logs of web\u{202e}1";
        let w = window(l).unwrap();
        assert_eq!((w.id, w.index, w.active, w.pane), (4, 2, true, 9));
        assert_eq!(w.name, "logs of web1");
        assert_eq!(window("@4 2 1 9 a b c"), None);
        assert_eq!(opened("@3 %12\n"), Some((3, 12)));
        let mut out = Vec::new();
        typed(&mut out, 3, b"a\r\xc3");
        assert_eq!(out, b"send-keys -t %3 -H 61 0d c3\n");
    }
}
