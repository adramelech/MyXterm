//! Session recordings (REC-001): what a terminal pane *received*, with times and size changes, in an asciicast file
//! (<https://docs.asciinema.org/manual/asciicast/v2/>), an open format that other tools play too.
//!
//! - [`record`] writes version 2, with the session log's bounded queue, writer thread and private files
//!   (`myxterm-sessionlog`). There is no path for input: a recording holds what was shown, so a password that a program
//!   shows is in it, and one typed at a silent prompt is not.
//! - [`Player`] plays versions 2 and 3, streamed from the file, into a [`Screen`].
//! - [`shelf`] is the folder of recordings: list, import, delete.
//!
//! A file may come from anybody: every length, size and time in it is bounded here ([`Reader`]).

#![forbid(unsafe_code)]

mod encode;
mod player;
mod read;
pub mod shelf;

pub use encode::{CastWriter, title_for};
pub use player::{IDLE_LIMIT, Player, SPEEDS, Screen, State};
pub use read::{
    Event, Header, MAX_COLS, MAX_FILE, MAX_LINE, MAX_ROWS, MAX_TIME, Problem, Reader, What,
};

use myxterm_sessionlog::{Config, Format, IfExists, Logger, Names, StartError, Timestamps};
use std::path::PathBuf;

/// The most bytes one recording gets; then it ends and says so.
pub const MAX_BYTES: u64 = 256 * 1000 * 1000;
/// The ending of the files.
pub const EXTENSION: &str = "cast";
/// One file per recording, all in one folder.
const TEMPLATE: &str = "{session}_{date}_{time}.log";

/// Starts a recording in `folder` of a pane that is `size` (columns, rows) now. Returns at once; the file is made on the
/// writer thread. Feed it with [`Logger::tap`] and tell it of new sizes with [`Logger::set_size`].
pub fn record(
    folder: PathBuf,
    names: Names,
    size: (u16, u16),
    on_event: impl Fn(myxterm_sessionlog::Event) + Send + Sync + 'static,
) -> Result<Logger, StartError> {
    record_up_to(folder, names, size, MAX_BYTES, on_event)
}

/// [`record`] with another cap.
pub fn record_up_to(
    folder: PathBuf,
    names: Names,
    size: (u16, u16),
    max_bytes: u64,
    on_event: impl Fn(myxterm_sessionlog::Event) + Send + Sync + 'static,
) -> Result<Logger, StartError> {
    let writer = CastWriter::new(title_for(&names), size);
    let config = Config {
        root: folder,
        template: TEMPLATE.into(),
        format: Format::Raw,
        timestamps: Timestamps::Off,
        rotate_bytes: None,
        input_lock: None,
        if_exists: IfExists::New,
        header: false,
        resume: None,
    };
    let logger = myxterm_sessionlog::start_encoded(
        config,
        names,
        EXTENSION,
        Box::new(writer),
        max_bytes,
        on_event,
    )?;
    logger.set_size(size.0, size.1);
    Ok(logger)
}
