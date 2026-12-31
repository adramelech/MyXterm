//! One unpacked instruction and its diff.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_mosh::inside;

fuzz_target!(|data: &[u8]| inside::message(data));
