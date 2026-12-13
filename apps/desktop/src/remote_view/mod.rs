//! What both remote-desktop tabs (RDP today, VNC next) draw and handle the same way (ADR-0014 point 3): the tiles,
//! the capture chords, the clipboard rules and the card and strip chrome. Pure functions and free-standing elements
//! only: each view keeps its own state machine, interceptor and cards (VNC-UI-R4 Q1: no generic view, no key-sink
//! trait).

pub mod capture;
pub mod chrome;
pub mod clipboard;
pub mod tiles;
