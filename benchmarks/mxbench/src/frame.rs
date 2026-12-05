//! In-process frame cost (F-PERF-1, TERM-002): what the terminal side of one rendered frame costs, measured on a real
//! [`Session`] (stream backend fed from memory, the same reader → filter → parser path as the built-in SSH engine),
//! without a window.
//!
//! Each frame is "take the screen the renderer needs" for a 120×40 pane (by default):
//! - `rebuild`: [`Session::snapshot`], a fresh `Snapshot` per frame: what `apps/desktop/src/terminal_view.rs` does
//!   on every frame until the renderer switches (TERM-002 step 3).
//! - `damage`: [`Session::snapshot_into`] on one kept `Snapshot`: only rows that may have changed are filled again.
//!   Also records the rows filled and changed per frame.
//!
//! `--mode rebuild,damage` interleaves the modes (for each run, scenario and text, one session per mode, back to
//! back), so both sides see the same machine load; each mode gets its own result.
//!
//! Scenarios, each with plain, colour (SGR every few cells) and CJK (wide characters) text:
//! - `full`: the whole screen is rewritten before every frame (cursor home, every row, no scrolling);
//! - `row`: one row is rewritten before every frame (typing / a status line);
//! - `scroll`: one new line scrolls the screen by one before every frame (`tail -f`, a slow flood);
//! - `idle`: nothing changed since the previous frame.
//!
//! Only the frame is timed and counted. Writing and parsing the input happen before, on the session's own thread,
//! and the frame waits until the reader asked for more bytes (everything sent so far is parsed and the terminal lock
//! is free). Allocations are those made by the measuring thread during the frame (a counting global allocator).
//! Not measured here: GPUI's shaping and painting in `paint_grid` (they need a window).

use crate::result::{BenchResult, Meta, Metric};
use crate::stats::{Direction, summarize};
use myxterm_terminal::{NoControl, Palette, Session, Size, Snapshot, Stream, StreamSpec};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct Options {
    /// One result per mode, measured interleaved.
    pub modes: Vec<Mode>,
    pub cols: u16,
    pub rows: u16,
    pub frames: usize,
    pub warmup: usize,
    pub runs: usize,
    pub subject: String,
    pub commit: Option<String>,
    pub notes: Option<String>,
}

/// How a frame takes the screen from the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Rebuild,
    Damage,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "rebuild" => Some(Mode::Rebuild),
            "damage" => Some(Mode::Damage),
            _ => None,
        }
    }

    /// A comma-separated list of modes, each once.
    pub fn parse_list(s: &str) -> Option<Vec<Mode>> {
        let mut out = Vec::new();
        for part in s.split(',') {
            let m = Mode::parse(part.trim())?;
            if !out.contains(&m) {
                out.push(m);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Rebuild => "rebuild",
            Mode::Damage => "damage",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Text {
    Plain,
    Colour,
    Cjk,
}

impl Text {
    const ALL: [Text; 3] = [Text::Plain, Text::Colour, Text::Cjk];
    fn name(self) -> &'static str {
        match self {
            Text::Plain => "plain",
            Text::Colour => "colour",
            Text::Cjk => "cjk",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Full,
    Row,
    Scroll,
    Idle,
}

impl Scenario {
    const ALL: [Scenario; 4] = [
        Scenario::Full,
        Scenario::Row,
        Scenario::Scroll,
        Scenario::Idle,
    ];
    fn name(self) -> &'static str {
        match self {
            Scenario::Full => "full",
            Scenario::Row => "row",
            Scenario::Scroll => "scroll",
            Scenario::Idle => "idle",
        }
    }
}

/// One row of `cols - 1` cells of `text`, varied by `seed` so consecutive frames differ.
fn row_bytes(text: Text, cols: u16, seed: u64, out: &mut Vec<u8>) {
    let width = usize::from(cols.saturating_sub(1)).max(1);
    let mut x = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    match text {
        Text::Plain => {
            for i in 0..width {
                let r = next();
                let b = if i % 9 == 8 {
                    b' '
                } else {
                    b'a' + (r % 26) as u8
                };
                out.push(b);
            }
        }
        Text::Colour => {
            let mut i = 0;
            while i < width {
                let r = next();
                // A colour change every 6 cells; every third run also sets a background.
                let fg = 16 + r % 216;
                out.extend_from_slice(format!("\x1b[38;5;{fg}m").as_bytes());
                if r % 3 == 0 {
                    out.extend_from_slice(format!("\x1b[48;5;{}m", 232 + r % 20).as_bytes());
                }
                for _ in 0..6.min(width - i) {
                    out.push(b'a' + (next() % 26) as u8);
                    i += 1;
                }
                out.extend_from_slice(b"\x1b[0m");
            }
        }
        Text::Cjk => {
            const WIDE: [char; 8] = ['漢', '字', 'か', 'な', '交', 'じ', 'り', '文'];
            let mut i = 0;
            while i + 2 <= width {
                if i % 10 == 8 {
                    out.push(b' ');
                    i += 1;
                    continue;
                }
                let mut b = [0u8; 4];
                out.extend_from_slice(WIDE[(next() % 8) as usize].encode_utf8(&mut b).as_bytes());
                i += 2;
            }
        }
    }
}

/// Bytes that redraw the whole screen from the top-left without scrolling.
fn screen_bytes(text: Text, cols: u16, rows: u16, seed: u64) -> Vec<u8> {
    let mut out = b"\x1b[H".to_vec();
    for r in 0..rows {
        row_bytes(
            text,
            cols,
            seed.wrapping_mul(1000).wrapping_add(u64::from(r)),
            &mut out,
        );
        out.extend_from_slice(b"\x1b[K");
        if r + 1 < rows {
            out.extend_from_slice(b"\r\n");
        }
    }
    out
}

/// What each frame of a scenario writes first (generated before timing).
fn frame_input(s: Scenario, text: Text, cols: u16, rows: u16, frame: usize) -> Vec<u8> {
    let seed = 7 + frame as u64;
    match s {
        Scenario::Full => screen_bytes(text, cols, rows, seed),
        Scenario::Row => {
            let mut out = format!("\x1b[{};1H", rows / 2).into_bytes();
            row_bytes(text, cols, seed, &mut out);
            out.extend_from_slice(b"\x1b[K");
            out
        }
        Scenario::Scroll => {
            let mut out = b"\r\n".to_vec();
            row_bytes(text, cols, seed, &mut out);
            out.extend_from_slice(b"\x1b[K");
            out
        }
        Scenario::Idle => Vec::new(),
    }
}

/// How many bytes the session's reader has handed to the parser, and how many of those are parsed for certain: the
/// stream reader parses a chunk completely (and releases the terminal lock) before it reads again.
#[derive(Default)]
struct Progress {
    state: Mutex<(u64, u64)>,
    cond: Condvar,
}

struct MemReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    progress: Arc<Progress>,
}

impl Read for MemReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            {
                let mut s = self
                    .progress
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                s.1 = s.0;
                self.progress.cond.notify_all();
            }
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                }
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        self.progress
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0 += n as u64;
        Ok(n)
    }
}

struct Feed {
    tx: Sender<Vec<u8>>,
    sent: u64,
    progress: Arc<Progress>,
}

impl Feed {
    /// Sends `bytes` and waits until they are parsed.
    fn write(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.sent += bytes.len() as u64;
        self.tx.send(bytes).map_err(|_| "session reader ended")?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut s = self
            .progress
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while s.1 < self.sent {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("timed out waiting for the parser".into());
            }
            s = self
                .progress
                .cond
                .wait_timeout(s, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        Ok(())
    }
}

fn open(cols: u16, rows: u16) -> Result<(Session, Feed), String> {
    let (tx, rx) = channel();
    let progress = Arc::new(Progress::default());
    let reader = MemReader {
        rx,
        buf: Vec::new(),
        pos: 0,
        progress: progress.clone(),
    };
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Stream {
                reader: Box::new(reader),
                writer: Box::new(io::sink()),
                control: Arc::new(NoControl),
                banner: None,
            })
        }),
    };
    let size = Size {
        cols,
        rows,
        cell_width: 8,
        cell_height: 16,
    };
    let session = Session::spawn_stream(spec, size, |_| {}).map_err(|e| e.to_string())?;
    Ok((
        session,
        Feed {
            tx,
            sent: 0,
            progress,
        },
    ))
}

struct Samples {
    micros: Vec<f64>,
    allocs: Vec<f64>,
    /// Rows filled and changed per frame (`damage` mode only).
    filled: Vec<f64>,
    changed: Vec<f64>,
}

fn run_one(opts: &Options, mode: Mode, s: Scenario, text: Text) -> Result<Samples, String> {
    let (session, mut feed) = open(opts.cols, opts.rows)?;
    let palette = Palette::default();
    // Setup: a full screen; the scroll scenario starts with the cursor on the last row.
    feed.write(screen_bytes(text, opts.cols, opts.rows, 1))?;
    let total = opts.warmup + opts.frames;
    let inputs: Vec<Vec<u8>> = (0..total)
        .map(|f| frame_input(s, text, opts.cols, opts.rows, f))
        .collect();
    let mut kept = Snapshot::default();
    let mut frame = || match mode {
        Mode::Rebuild => {
            let snap = session.snapshot(&palette);
            std::hint::black_box(&snap);
            None
        }
        Mode::Damage => {
            let stats = session.snapshot_into(&palette, &mut kept);
            std::hint::black_box(&kept);
            Some(stats)
        }
    };
    frame();
    let mut samples = Samples {
        micros: Vec::with_capacity(opts.frames),
        allocs: Vec::with_capacity(opts.frames),
        filled: Vec::with_capacity(opts.frames),
        changed: Vec::with_capacity(opts.frames),
    };
    for (i, input) in inputs.into_iter().enumerate() {
        feed.write(input)?;
        let a0 = crate::alloc::count();
        let t0 = Instant::now();
        let stats = frame();
        let dt = t0.elapsed();
        let a = crate::alloc::count() - a0;
        if i >= opts.warmup {
            samples.micros.push(dt.as_secs_f64() * 1e6);
            samples.allocs.push(a as f64);
            if let Some(st) = stats {
                samples.filled.push(st.filled as f64);
                samples.changed.push(st.changed as f64);
            }
        }
    }
    drop(feed);
    Ok(samples)
}

fn median(v: &[f64]) -> f64 {
    summarize(v).map(|s| s.median).unwrap_or(f64::NAN)
}

type PerMetric = BTreeMap<String, (&'static str, Vec<f64>)>;

fn push(per: &mut PerMetric, name: String, unit: &'static str, value: f64) {
    per.entry(name).or_insert((unit, Vec::new())).1.push(value);
}

/// One result per mode in `opts.modes`, measured interleaved.
pub fn run(opts: &Options) -> Result<Vec<BenchResult>, String> {
    let mut per_mode: Vec<PerMetric> = opts.modes.iter().map(|_| BTreeMap::new()).collect();
    for run in 0..opts.runs {
        for s in Scenario::ALL {
            for text in Text::ALL {
                for (mode, per_metric) in opts.modes.iter().zip(per_mode.iter_mut()) {
                    let samples = run_one(opts, *mode, s, text)?;
                    let key = format!("{}-{}", s.name(), text.name());
                    let us = median(&samples.micros);
                    let al = median(&samples.allocs);
                    eprintln!(
                        "run {run}: {:<7} {key:<14} median {us:>9.2} µs  p95 {:>9.2} µs  allocs/frame median {al:>6.0} max {:>6.0}{}",
                        mode.name(),
                        summarize(&samples.micros)
                            .map(|s| s.p95)
                            .unwrap_or(f64::NAN),
                        samples.allocs.iter().copied().fold(0.0, f64::max),
                        if samples.filled.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "  rows filled median {:.0} changed median {:.0}",
                                median(&samples.filled),
                                median(&samples.changed)
                            )
                        }
                    );
                    push(per_metric, format!("{key}-us"), "us", us);
                    push(per_metric, format!("{key}-allocs"), "allocs", al);
                    if !samples.filled.is_empty() {
                        push(
                            per_metric,
                            format!("{key}-filled"),
                            "rows",
                            median(&samples.filled),
                        );
                        push(
                            per_metric,
                            format!("{key}-changed"),
                            "rows",
                            median(&samples.changed),
                        );
                    }
                }
            }
        }
    }
    let mut results = Vec::new();
    for (mode, per_metric) in opts.modes.iter().zip(per_mode) {
        let mut metrics = BTreeMap::new();
        for (name, (unit, samples)) in per_metric {
            metrics.insert(
                name,
                Metric {
                    unit: unit.into(),
                    direction: Direction::LowerIsBetter,
                    summary: summarize(&samples).ok_or("no valid samples")?,
                    samples,
                },
            );
        }
        let mut meta = Meta::collect(&opts.subject, opts.commit.clone(), opts.notes.clone());
        let interleaved: Vec<&str> = opts.modes.iter().map(|m| m.name()).collect();
        for (k, v) in [
            ("mode", mode.name().to_string()),
            ("interleaved_with", interleaved.join(",")),
            ("grid", format!("{}x{}", opts.cols, opts.rows)),
            ("frames", opts.frames.to_string()),
            ("warmup", opts.warmup.to_string()),
            ("runs", opts.runs.to_string()),
            (
                "method",
                "in-process stream session; each metric's samples are per-run medians".to_string(),
            ),
        ] {
            meta.params.insert(k.to_string(), v);
        }
        results.push(BenchResult {
            schema: crate::result::SCHEMA,
            tool: format!("mxbench {}", env!("CARGO_PKG_VERSION")),
            benchmark: format!("frame/{}", mode.name()),
            meta,
            metrics,
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_lists_parse() {
        assert_eq!(
            Mode::parse_list("rebuild, damage,rebuild"),
            Some(vec![Mode::Rebuild, Mode::Damage])
        );
        assert_eq!(Mode::parse_list("damage"), Some(vec![Mode::Damage]));
        assert_eq!(Mode::parse_list("fast"), None);
        assert_eq!(Mode::parse_list(""), None);
    }

    #[test]
    fn rows_fill_the_width_without_wrapping() {
        for text in Text::ALL {
            let mut out = Vec::new();
            row_bytes(text, 120, 3, &mut out);
            let s = String::from_utf8(out).expect("utf-8");
            // Strip SGR sequences, then count cells.
            let mut cells = 0;
            let mut it = s.chars().peekable();
            while let Some(c) = it.next() {
                if c == '\x1b' {
                    for d in it.by_ref() {
                        if d == 'm' {
                            break;
                        }
                    }
                    continue;
                }
                cells += if c.is_ascii() { 1 } else { 2 };
            }
            assert!((117..=119).contains(&cells), "{}: {cells}", text.name());
        }
    }
}
