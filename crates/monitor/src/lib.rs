//! Host monitoring (MON-001, `docs/design/HOST_MONITORING.md`): figures of a Linux host for the panel of the terminal
//! in front. Read-only: nothing on the host is changed, and nothing it prints is ever run or put into a command.

pub mod board;
mod brief;
pub mod cards;
mod client;
mod model;
pub mod proc;
pub mod procs;
mod script;

pub use brief::{Brief, Readout};
pub use client::{Client, Greeting, Stop};
pub use model::{Figures, Limits, Model, POINTS, Point, Processes};
pub use script::{Ask, COMMAND};
