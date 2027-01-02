//! Pieces of instructions in any order, repeated, contradicting: bounded, no panic.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_mosh::inside;

fuzz_target!(|data: &[u8]| inside::pieces(data));
