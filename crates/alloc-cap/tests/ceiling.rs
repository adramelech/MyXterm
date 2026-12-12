//! The allocator as a process's global allocator: the limit holds from the first allocation, live bytes are counted,
//! and a process that allocates past the limit dies (checked in a child process: this test binary re-runs itself).

use myxterm_alloc_cap::Capped;
use std::process::Command;

const LIMIT: usize = 64 << 20;

#[global_allocator]
static ALLOC: Capped = Capped::new(LIMIT);

const CHILD: &str = "MYXTERM_ALLOC_CAP_CHILD";

#[test]
fn the_limit_is_in_force_before_main() {
    // No setter ran: the constructor's limit is the limit.
    assert_eq!(ALLOC.budget().limit(), LIMIT);
    assert_ne!(ALLOC.budget().limit(), usize::MAX);
}

#[test]
fn live_bytes_are_counted() {
    // Other test threads allocate and free concurrently: only the high-water mark is certain.
    let v = vec![1u8; 8 << 20];
    assert!(ALLOC.budget().peak() >= 8 << 20);
    assert_eq!(v[v.len() - 1], 1);
}

#[test]
fn allocating_past_the_limit_ends_the_process() {
    if std::env::var_os(CHILD).is_some() {
        let v = vec![7u8; 2 * LIMIT];
        // Unreachable: the allocation is refused and the process aborts.
        println!("allocated {}", v[v.len() - 1]);
        std::process::exit(0);
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "allocating_past_the_limit_ends_the_process",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(!out.status.success(), "the child must not survive: {out:?}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("allocated"));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("memory allocation"),
        "{out:?}"
    );
}
