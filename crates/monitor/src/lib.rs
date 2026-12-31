//! Host monitoring (MON-001, `docs/design/HOST_MONITORING.md`): figures of a Linux host for the panel of the terminal
//! in front. Nothing on the host is changed but by [`procs::act`], for one process and after a question; nothing the host
//! prints is ever run or put into a command.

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
