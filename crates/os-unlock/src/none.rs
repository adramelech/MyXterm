//! No way to ask.

use crate::{Answer, NoWay, Way};

pub fn way() -> Result<Way, NoWay> {
    Err(NoWay::NotHere)
}

pub fn ask(_: Way, _: &str, _: Option<isize>) -> Answer {
    Answer::NoWay(String::new())
}

pub fn idle() -> Option<std::time::Duration> {
    None
}
