//! A whole session with a hostile server that has the key (`inside::session` says what must hold).

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_mosh::inside;

fuzz_target!(|data: &[u8]| inside::session(data));
