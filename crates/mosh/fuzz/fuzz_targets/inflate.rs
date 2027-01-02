//! One packed instruction: bounded output, and where the pieces end doesn't matter.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_mosh::inside;

fuzz_target!(|data: &[u8]| inside::inflate(data));
